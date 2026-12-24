//! The run itself, on Linux and macOS: spawn, watch, stop, sweep, reap, drain.

#![expect(
    clippy::disallowed_methods,
    reason = "supervise is the bounded runner: it spawns the child in its own process group under \
        a deadline with capped capture, and no other module spawns"
)]

use std::convert::Infallible;
use std::io::{self, Write as _};
use std::os::unix::process::CommandExt as _;
use std::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use super::group::{Group, POLL_MAX, POLL_MIN, Reservation};
use super::reader::Reader;
use super::stop::Switch;
use super::{Captured, End, Outcome, Output, Overflow, Run, Stopped};
use crate::signal::{self, Hold};
use crate::{Error, StopSignal};

/// The longest deadline or grace a run honours: about ten years. A longer
/// one, up to `Duration::MAX`, is treated as this.
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 365 * 24 * 60 * 60);

/// How long the readers get after the sweep to reach end of file.
const DRAIN_WAIT: Duration = Duration::from_secs(2);

/// Whether another thread asked this run to stop.
pub(super) trait Stop {
    /// Proof that a request was accepted. A run without a handle has none.
    type Accepted: Copy;

    fn accepted(&self) -> Option<Self::Accepted>;

    /// Refuse every later request, and return one that was accepted before.
    fn close(&self) -> Option<Self::Accepted>;
}

/// Proof that a [`Switch`] accepted a request.
#[derive(Clone, Copy)]
pub(super) struct Accepted;

impl Stop for Switch {
    type Accepted = Accepted;

    fn accepted(&self) -> Option<Accepted> {
        self.requested().then_some(Accepted)
    }

    fn close(&self) -> Option<Accepted> {
        Self::close(self).then_some(Accepted)
    }
}

/// A run without a handle: nothing can ask it to stop.
pub(super) struct Unstoppable;

impl Stop for Unstoppable {
    type Accepted = Infallible;

    fn accepted(&self) -> Option<Infallible> {
        None
    }

    fn close(&self) -> Option<Infallible> {
        None
    }
}

/// How a run finished, with the proof when it was stopped.
pub(super) enum Finished<A> {
    Ended(Outcome),
    Stopped(A, Stopped),
}

/// Why watching the leader stopped.
#[derive(Clone, Copy)]
enum Watched<A> {
    Exited,
    TimedOut,
    OutputLimit,
    Interrupted(StopSignal),
    Stopped(A),
}

pub(super) fn run<S: Stop>(run: Run, stop: &S) -> Result<Finished<S::Accepted>, Error> {
    let Run {
        mut command,
        deadline,
        input,
        output,
        grace,
    } = run;
    let program = command.get_program().to_owned();
    let spawn_error = |source| Error::Spawn {
        program: program.clone(),
        source,
    };

    // Declared before the group so a panic or early return sweeps the
    // group before the last guard restores and redelivers a held signal.
    let hold = Hold::new().map_err(spawn_error)?;
    if let Some(signal) = signal::pending() {
        return Ok(interrupted_before_spawn(signal));
    }
    if let Some(accepted) = stop.accepted() {
        return Ok(stopped_before_spawn(accepted, hold));
    }

    let reservation = Reservation::new().map_err(spawn_error)?;
    command.process_group(0);
    command.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let combined = match output {
        Output::Separate { .. } => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
            None
        }
        Output::Combined(_) => {
            let (log, writer) = io::pipe().map_err(spawn_error)?;
            command
                .stdout(writer.try_clone().map_err(spawn_error)?)
                .stderr(writer);
            Some(log)
        }
    };
    if let Some(signal) = signal::pending() {
        return Ok(interrupted_before_spawn(signal));
    }
    if let Some(accepted) = stop.accepted() {
        return Ok(stopped_before_spawn(accepted, hold));
    }
    let mut group = Group::new(command.spawn().map_err(spawn_error)?, reservation);
    // The command holds the parent's copy of a combined log's write end; the
    // log reaches end of file only once it is closed.
    drop(command);
    let started = Instant::now();

    let (overflow_tx, overflow) = mpsc::channel();
    // A thread the OS cannot create fails the run; the guard sweeps.
    let readers = match group.child_mut() {
        Some(child) => {
            start_io(child, input, output, combined, &overflow_tx).map_err(spawn_error)?
        }
        None => Vec::new(),
    };
    drop(overflow_tx);

    // A deadline or grace too far to represent (`Duration::MAX`) saturates
    // to a finite bound, so the run always reaches SIGKILL and never panics.
    let watched = watch(&mut group, after(started, deadline), &overflow, stop);
    // From here on a request comes too late. One accepted before, even if the
    // watcher saw another end first, makes this a stopped run: its caller was
    // told so.
    let watched = match (stop.close(), watched) {
        (Some(accepted), Watched::Exited | Watched::TimedOut | Watched::OutputLimit) => {
            Watched::Stopped(accepted)
        }
        (_, watched) => watched,
    };
    if matches!(
        watched,
        Watched::TimedOut | Watched::Interrupted(_) | Watched::Stopped(_)
    ) {
        group.polite_stop();
        group.wait_for_leader(after(Instant::now(), grace));
    }
    let reaped = group.reap();
    let swept = reaped.as_ref().is_some_and(|reaped| reaped.swept);

    let drained_by = Instant::now() + DRAIN_WAIT;
    let mut streams = readers.into_iter().map(|reader| reader.collect(drained_by));
    let stdout = streams.next();
    let stderr = streams.next();
    let kill_overflowed = [&stdout, &stderr]
        .into_iter()
        .flatten()
        .any(|(cap, captured)| cap.overflow() == Overflow::Kill && captured.truncated);
    // A signal can also arrive while a deadline stop is in progress or
    // while sweeping or draining an already stopped group.
    let late_signal = hold.finish();
    let watched = match watched {
        Watched::Interrupted(_) => watched,
        Watched::Exited | Watched::TimedOut | Watched::OutputLimit | Watched::Stopped(_) => {
            late_signal.map_or(watched, Watched::Interrupted)
        }
    };
    let stdout = stdout.map_or_else(empty, |(_, captured)| captured);
    let stderr = stderr.map_or_else(empty, |(_, captured)| captured);
    let end = match watched {
        Watched::Interrupted(signal) => End::Interrupted(signal),
        Watched::TimedOut => End::TimedOut,
        Watched::OutputLimit => End::OutputLimit,
        Watched::Exited if kill_overflowed => End::OutputLimit,
        Watched::Exited => match reaped.and_then(|reaped| reaped.status) {
            Some(Ok(status)) => End::Exited(status),
            Some(Err(source)) => return Err(spawn_error(source)),
            None => {
                return Err(spawn_error(io::Error::other(
                    "the child's exit status could not be collected",
                )));
            }
        },
        Watched::Stopped(accepted) => {
            let stopped = Stopped {
                started: true,
                stdout,
                stderr,
                swept,
            };
            return Ok(Finished::Stopped(accepted, stopped));
        }
    };
    Ok(Finished::Ended(Outcome {
        end,
        stdout,
        stderr,
        swept,
    }))
}

/// Start the input writer and one reader per output pipe, stdout's first.
fn start_io(
    child: &mut Child,
    input: Option<Vec<u8>>,
    output: Output,
    combined: Option<io::PipeReader>,
    overflow: &Sender<()>,
) -> io::Result<Vec<Reader>> {
    if let (Some(mut pipe), Some(bytes)) = (child.stdin.take(), input) {
        // A child that stops reading gets its pipe closed by the sweep at the
        // latest; the write then fails and the thread ends.
        thread::Builder::new()
            .name(String::from("cw-supervise-stdin"))
            .spawn(move || {
                let _ = pipe.write_all(&bytes);
            })?;
    }
    let mut readers = Vec::with_capacity(2);
    match (output, combined) {
        (Output::Combined(cap), Some(log)) => {
            readers.push(Reader::start(log, cap, overflow.clone())?);
        }
        (Output::Separate { stdout, stderr }, _) => {
            if let Some(pipe) = child.stdout.take() {
                readers.push(Reader::start(pipe, stdout, overflow.clone())?);
            }
            if let Some(pipe) = child.stderr.take() {
                readers.push(Reader::start(pipe, stderr, overflow.clone())?);
            }
        }
        (Output::Combined(_), None) => {}
    }
    Ok(readers)
}

/// Watch for a held signal, an accepted stop, the leader exiting, the
/// deadline passing or a stream passing a kill cap.
fn watch<S: Stop>(
    group: &mut Group,
    deadline: Instant,
    overflow: &Receiver<()>,
    stop: &S,
) -> Watched<S::Accepted> {
    let mut poll = POLL_MIN;
    loop {
        if let Some(signal) = signal::pending() {
            return Watched::Interrupted(signal);
        }
        if let Some(accepted) = stop.accepted() {
            return Watched::Stopped(accepted);
        }
        if overflow.try_recv().is_ok() {
            return Watched::OutputLimit;
        }
        if group.leader_exited() {
            return Watched::Exited;
        }
        let now = Instant::now();
        if now >= deadline {
            return Watched::TimedOut;
        }
        let wait = poll.min(deadline - now);
        match overflow.recv_timeout(wait) {
            Ok(()) => return signal::pending().map_or(Watched::OutputLimit, Watched::Interrupted),
            Err(RecvTimeoutError::Timeout) => {}
            // Every reader has finished; nothing can overflow any more.
            Err(RecvTimeoutError::Disconnected) => thread::sleep(wait),
        }
        poll = (poll * 2).min(POLL_MAX);
    }
}

fn interrupted_before_spawn<A>(signal: StopSignal) -> Finished<A> {
    Finished::Ended(Outcome {
        end: End::Interrupted(signal),
        stdout: empty(),
        stderr: empty(),
        swept: true,
    })
}

/// A stop accepted before the child was started, unless a signal arrived
/// while the run held it.
fn stopped_before_spawn<A>(accepted: A, hold: Hold) -> Finished<A> {
    match hold.finish() {
        Some(signal) => interrupted_before_spawn(signal),
        None => Finished::Stopped(
            accepted,
            Stopped {
                started: false,
                stdout: empty(),
                stderr: empty(),
                swept: true,
            },
        ),
    }
}

/// `from + wait`, with `wait` saturated to [`LONGEST_WAIT`] so the sum is
/// always representable.
fn after(from: Instant, wait: Duration) -> Instant {
    from.checked_add(wait.min(LONGEST_WAIT)).unwrap_or(from)
}

/// A stream that was not captured on a pipe of its own: nothing, and nothing
/// missing.
fn empty() -> Captured {
    Captured {
        bytes: Vec::new(),
        truncated: false,
        complete: true,
    }
}
