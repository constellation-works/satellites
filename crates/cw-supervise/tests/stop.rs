//! Stopping one run from another thread, through the public API.

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod support;

use cw_supervise::{End, Error, Finish, Outcome, Run, StopHandle, StoppableRun, Stopped};
use std::io;
use std::mem::MaybeUninit;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::Command;
use std::ptr;
use std::thread;
use std::time::{Duration, Instant};

use support::{Reaper, TestResult, gone_within, pids, sh, written};

const DEADLINE: Duration = Duration::from_secs(20);

/// Long enough for a run to have settled on its longest wait between looks.
const SETTLED: Duration = Duration::from_millis(300);

/// Longer than any of these stops should take, shorter than the deadline and
/// than what the children sleep.
const SOON: Duration = Duration::from_secs(10);

fn stopped(finish: Finish) -> Result<Stopped, String> {
    match finish {
        Finish::Stopped(stopped) => Ok(stopped),
        Finish::Ended(outcome) => Err(format!("not stopped: {outcome:?}")),
    }
}

fn ended(finish: Finish) -> Result<Outcome, String> {
    match finish {
        Finish::Ended(outcome) => Ok(outcome),
        Finish::Stopped(stopped) => Err(format!("stopped: {stopped:?}")),
    }
}

/// Run on this thread while another one calls `stop` after `wait`. Returns
/// what the call answered and how long after it the run returned.
fn stop_after(
    wait: Duration,
    run: StoppableRun,
    handle: StopHandle,
) -> Result<(Finish, bool, Duration), Box<dyn std::error::Error>> {
    let stopper = thread::spawn(move || {
        thread::sleep(wait);
        let asked = Instant::now();
        (handle.stop(), asked)
    });
    let finish = run.run()?;
    let returned = Instant::now();
    let (accepted, asked) = stopper.join().map_err(|_panic| "the stopper panicked")?;
    Ok((finish, accepted, returned.saturating_duration_since(asked)))
}

/// Arranges for `command` to start with `SIGTERM` blocked. The mask survives
/// `exec`, so a signal sent before the program installs its handler stays
/// pending until the program unblocks it, instead of ending it.
fn block_sigterm_before_exec(command: &mut Command) {
    // SAFETY: `pre_exec` runs `block_sigterm` in the forked child before
    // `exec`; that function makes only async-signal-safe libc calls.
    unsafe {
        command.pre_exec(block_sigterm);
    }
}

/// Runs in the forked child before `exec`, so it makes only async-signal-safe
/// calls and allocates nothing.
fn block_sigterm() -> io::Result<()> {
    let mut set = MaybeUninit::<libc::sigset_t>::uninit();
    // SAFETY: `set` is writable storage for one signal set. `sigemptyset`
    // initializes it before `sigaddset` and `sigprocmask` read it.
    unsafe {
        if libc::sigemptyset(set.as_mut_ptr()) != 0
            || libc::sigaddset(set.as_mut_ptr(), libc::SIGTERM) != 0
            || libc::sigprocmask(libc::SIG_BLOCK, set.as_ptr(), ptr::null_mut()) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[test]
fn a_stop_ends_the_group_politely_and_keeps_the_output() -> TestResult {
    // The shell answers SIGTERM; the process it leaves behind has to go too.
    let script = "hold 30 & echo $!; trap 'echo asked; exit 7' TERM; wait";
    let scratch = tempfile::tempdir()?;
    let reaper = Reaper::new(scratch.path())?;
    let (run, handle) = Run::new(reaper.sh(script, &[]), DEADLINE).stoppable();
    let (finish, accepted, took) = stop_after(SETTLED, run, handle)?;

    let stopped = stopped(finish)?;
    let left = pids(&stopped.stdout.bytes);
    assert!(accepted);
    assert!(stopped.started && stopped.swept, "{stopped:?}");
    assert!(
        stopped.stdout.bytes.ends_with(b"asked\n"),
        "SIGTERM came first: {stopped:?}"
    );
    assert!(took < SOON, "{took:?}");
    assert_eq!(left.len(), 1);
    assert!(gone_within(left[0], SOON), "the group was swept");
    Ok(())
}

#[test]
fn a_child_that_ignores_the_stop_is_killed_after_the_grace() -> TestResult {
    let grace = Duration::from_millis(400);
    let (run, handle) = Run::new(
        sh("trap '' TERM; while :; do sleep 0.05; done", &[]),
        DEADLINE,
    )
    .grace(grace)
    .stoppable();
    let (finish, accepted, took) = stop_after(SETTLED, run, handle)?;

    let stopped = stopped(finish)?;
    assert!(accepted && stopped.started && stopped.swept, "{stopped:?}");
    assert!(took >= grace && took < SOON, "{took:?}");
    Ok(())
}

#[test]
fn the_first_signal_follows_a_stop_at_once() -> TestResult {
    // The documented 20 ms are the wait between two looks. A busy machine
    // adds to one try, so the best of several is held to a bound that a wait
    // of a different size would miss.
    let mut best = Duration::MAX;
    for _ in 0..8 {
        let (run, handle) = Run::new(sh("exec sleep 30", &[]), DEADLINE).stoppable();
        let (finish, accepted, took) = stop_after(SETTLED, run, handle)?;
        assert!(accepted && stopped(finish)?.started);
        best = best.min(took);
    }
    assert!(best < Duration::from_millis(100), "{best:?}");
    Ok(())
}

#[test]
fn a_stop_before_the_start_starts_no_child() -> TestResult {
    let root = tempfile::tempdir()?;
    let marker = root.path().join("started");
    let marker_text = marker.to_str().ok_or("a UTF-8 path")?;
    let (run, handle) = Run::new(sh(": > \"$1\"", &[marker_text]), DEADLINE).stoppable();
    assert!(handle.stop());

    let stopped = stopped(run.run()?)?;
    assert!(!stopped.started && stopped.swept, "{stopped:?}");
    assert!(stopped.stdout.bytes.is_empty() && stopped.stderr.bytes.is_empty());
    assert!(stopped.stdout.complete && stopped.stderr.complete);
    assert!(!marker.try_exists()?, "no child ran");
    Ok(())
}

#[test]
fn a_stop_after_the_end_answers_that_it_is_too_late() -> TestResult {
    let (run, handle) = Run::new(sh("echo done", &[]), DEADLINE).stoppable();
    let outcome = ended(run.run()?)?;

    assert!(matches!(outcome.end, End::Exited(status) if status.success()));
    assert_eq!(outcome.stdout.bytes, b"done\n");
    assert!(!handle.stop());
    assert!(!handle.stop(), "and says so again");
    Ok(())
}

#[test]
fn a_deadline_and_an_output_limit_are_not_a_stop() -> TestResult {
    let (run, handle) = Run::new(sh("exec sleep 30", &[]), Duration::from_millis(100)).stoppable();
    assert!(matches!(ended(run.run()?)?.end, End::TimedOut));
    assert!(!handle.stop());

    let (run, handle) = Run::new(sh("yes", &[]), DEADLINE)
        .stdout(cw_supervise::Cap::kill(16))
        .stoppable();
    assert!(matches!(ended(run.run()?)?.end, End::OutputLimit));
    assert!(!handle.stop());
    Ok(())
}

#[test]
fn a_repeated_stop_and_one_through_a_clone_answer_as_the_first_did() -> TestResult {
    let (run, handle) = Run::new(sh("exec sleep 30", &[]), DEADLINE).stoppable();
    let clone = handle.clone();
    let (finish, accepted, _) = stop_after(SETTLED, run, clone.clone())?;

    assert!(accepted && stopped(finish)?.started);
    assert!(handle.stop() && clone.stop(), "also after the run returned");
    Ok(())
}

#[test]
fn a_dropped_handle_stops_nothing() -> TestResult {
    let (run, handle) = Run::new(sh("sleep 0.2; echo done", &[]), DEADLINE).stoppable();
    drop(handle);
    assert_eq!(ended(run.run()?)?.stdout.bytes, b"done\n");
    Ok(())
}

#[test]
fn a_run_that_was_dropped_or_failed_is_too_late_to_stop() {
    let (run, handle) = Run::new(sh("exit 0", &[]), DEADLINE).stoppable();
    drop(run);
    assert!(!handle.stop());

    let missing = Path::new("/nonexistent/program");
    let (run, handle) = Run::new(Command::new(missing), DEADLINE).stoppable();
    assert!(matches!(run.run(), Err(Error::Spawn { .. })));
    assert!(!handle.stop());
}

#[test]
fn a_stop_leaves_the_other_runs_and_the_process_alone() -> TestResult {
    let scratch = tempfile::tempdir()?;
    // The other runs say that they are live, then wait for the gate to drop.
    let gate = Reaper::new(scratch.path())?;
    let ready = ["other", "plain", "target"].map(|name| scratch.path().join(name));
    let [other_ready, plain_ready, target_ready] = &ready;
    let waits = |ready: &Path, says: &str| -> Result<Command, &str> {
        let script = format!(": > \"$1\"; (hold 20); echo {says}");
        Ok(gate.sh(&script, &[ready.to_str().ok_or("a UTF-8 path")?]))
    };
    let (other, _other_handle) = Run::new(waits(other_ready, "finished")?, DEADLINE).stoppable();
    let other = thread::spawn(move || other.run());
    let plain = Run::new(waits(plain_ready, "plain")?, DEADLINE);
    let plain = thread::spawn(move || plain.run());
    let target = sh(
        ": > \"$1\"; exec sleep 30",
        &[target_ready.to_str().ok_or("a UTF-8 path")?],
    );
    let (target, handle) = Run::new(target, DEADLINE).stoppable();
    let target = thread::spawn(move || target.run());
    written(other_ready, || !other.is_finished())?;
    written(plain_ready, || !plain.is_finished())?;
    written(target_ready, || !target.is_finished())?;

    assert!(handle.stop());
    let target = target
        .join()
        .map_err(|_panic| "the target run panicked")??;
    assert!(stopped(target)?.started);
    assert!(!other.is_finished() && !plain.is_finished(), "still live");
    drop(gate);

    let other = ended(other.join().map_err(|_panic| "the other run panicked")??)?;
    assert_eq!(other.stdout.bytes, b"finished\n");
    let plain = plain.join().map_err(|_panic| "the plain run panicked")??;
    assert_eq!(plain.stdout.bytes, b"plain\n");
    Ok(())
}

#[test]
fn the_answer_and_the_result_always_agree() -> TestResult {
    // Both orders, each made to happen. First the request comes while the
    // child is live: it is in time, also though the child then ends by itself.
    let scratch = tempfile::tempdir()?;
    let child_gate = Reaper::new(scratch.path())?;
    let ready = scratch.path().join("ready");
    let command = child_gate.sh(
        ": > \"$1\"; hold 20",
        &[ready.to_str().ok_or("a UTF-8 path")?],
    );
    let (run, handle) = Run::new(command, DEADLINE).stoppable();
    let run = thread::spawn(move || run.run());
    written(&ready, || !run.is_finished())?;
    let accepted = handle.stop();
    drop(child_gate);
    let finish = run.join().map_err(|_panic| "the run panicked")??;
    assert!(accepted);
    assert!(stopped(finish)?.started);

    // Then the run decides its own end first: its deadline passes, so it
    // closes the stop handle before sending SIGTERM and waiting through the
    // grace. The child stays in its handler until the test drops the gate
    // after calling stop, so the refusal does not depend on orphan reaping or
    // beating the fixed output-drain cutoff. The child starts with SIGTERM
    // blocked and unblocks it only behind its handler, so the deadline's
    // SIGTERM waits for the handler however long the child takes to start.
    let scratch = tempfile::tempdir()?;
    let child_gate = Reaper::new(scratch.path())?;
    let closed = scratch.path().join("closed");
    let mut command = child_gate.perl(
        r#"
        use POSIX ();
        $SIG{TERM} = sub {
            open my $file, ">", "$ARGV[0].new" or die "open: $!";
            print $file "closed\n" or die "print: $!";
            close $file or die "close: $!";
            rename "$ARGV[0].new", $ARGV[0] or die "rename: $!";
            hold(20);
        };
        POSIX::sigprocmask(POSIX::SIG_UNBLOCK(), POSIX::SigSet->new(POSIX::SIGTERM()))
            or die "unblock: $!";
        hold(20);
        "#,
    );
    block_sigterm_before_exec(&mut command);
    command.arg(&closed);
    let (run, handle) = Run::new(command, Duration::from_secs(1))
        .grace(DEADLINE)
        .stoppable();
    let run = thread::spawn(move || run.run());
    written(&closed, || !run.is_finished())?;
    let accepted = handle.stop();
    drop(child_gate);
    let finish = run.join().map_err(|_panic| "the run panicked")??;
    assert!(!accepted);
    let outcome = ended(finish)?;
    assert!(matches!(outcome.end, End::TimedOut), "{outcome:?}");
    Ok(())
}

#[test]
fn a_handle_goes_to_any_thread() {
    fn any_thread<T: Send + Sync + 'static>() {}
    any_thread::<StopHandle>();
}
