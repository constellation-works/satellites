//! One bounded run of a child process: the [`Run`] builder and what it
//! returns.
//!
//! ```no_run
//! use cw_supervise::{Cap, Run};
//! use std::process::Command;
//! use std::time::Duration;
//!
//! # fn main() -> Result<(), cw_supervise::Error> {
//! let mut command = Command::new("sort");
//! command.arg("-u");
//! let outcome = Run::new(command, Duration::from_secs(10)) // the deadline is required
//!     .stdin("b\na\nb\n")                                  // default: none, the child reads EOF
//!     .stdout(Cap::kill(1 << 20))                          // request a group sweep past 1 MiB
//!     .grace(Duration::from_millis(500))                   // default 1 s
//!     .run()?;
//! assert_eq!(outcome.stdout.bytes, b"a\nb\n");
//! if !outcome.swept {
//!     eprintln!("group cleanup was not verified");
//! }
//! # Ok(())
//! # }
//! ```

mod cap;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod group;
mod outcome;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod reader;
mod stop;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod supervise;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests;

use std::fmt;
use std::process::Command;
use std::time::Duration;

use crate::Error;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use supervise::{Finished, Unstoppable};

pub use crate::stop_signal::StopSignal;
pub use cap::{Cap, Overflow};
pub use outcome::{Captured, End, Outcome};
pub use stop::{Finish, StopHandle, StoppableRun, Stopped};

/// The grace after `SIGTERM` when the caller sets none.
const DEFAULT_GRACE: Duration = Duration::from_secs(1);

/// The stdout cap when the caller sets none: keep 1 MiB, drain the rest.
const DEFAULT_STDOUT: Cap = Cap::truncate(1 << 20);

/// The stderr cap when the caller sets none: keep 64 KiB, drain the rest.
const DEFAULT_STDERR: Cap = Cap::truncate(64 << 10);

/// A child process to run within bounds.
///
/// Built from the caller's [`Command`] and a required deadline; the other
/// settings have defaults. [`Run::run`] sets the process group and the three
/// stdio handles on the command itself, replacing anything the caller set
/// for them.
///
/// Its `Debug` output names the program and the variables the command sets or
/// removes, and counts the arguments and the input bytes. It holds no
/// argument, variable value or input.
///
/// # Stopping a run from another thread
///
/// Make it with [`stoppable`](Self::stoppable): the handle stops this one run
/// and the process carries on.
///
/// Sending this process `SIGTERM` is for ending all of it, and works only
/// while that signal has its default action. The signal is held for the whole
/// process, so every live run in it stops its child, not only one. When the
/// last live run ends, the signal is sent on to the process, before that run
/// returns, and the default action ends the process.
#[must_use = "a Run does nothing until `run` is called"]
pub struct Run {
    command: Command,
    deadline: Duration,
    input: Option<Vec<u8>>,
    output: Output,
    grace: Duration,
}

impl Run {
    /// A run of `command` that is stopped once `deadline` has passed since
    /// the child started.
    ///
    /// The deadline is measured with [`std::time::Instant`], which on macOS
    /// and Linux does not count the time the machine sleeps.
    ///
    /// Defaults: no input (the child reads end of file), stdout kept up to
    /// 1 MiB and stderr up to 64 KiB, both under [`Overflow::Truncate`], and a
    /// 1 s grace between `SIGTERM` and `SIGKILL`.
    pub fn new(command: Command, deadline: Duration) -> Self {
        Self {
            command,
            deadline,
            input: None,
            output: Output::Separate {
                stdout: DEFAULT_STDOUT,
                stderr: DEFAULT_STDERR,
            },
            grace: DEFAULT_GRACE,
        }
    }

    fn separate_stdout(&self) -> Cap {
        match self.output {
            Output::Separate { stdout, .. } => stdout,
            Output::Combined(_) => DEFAULT_STDOUT,
        }
    }

    fn separate_stderr(&self) -> Cap {
        match self.output {
            Output::Separate { stderr, .. } => stderr,
            Output::Combined(_) => DEFAULT_STDERR,
        }
    }

    /// Give the child `bytes` on its stdin, written from a thread; the pipe
    /// is closed when the write ends. A child that exits without reading all
    /// of it is not an error, while `SIGPIPE` is ignored, as Rust programs
    /// leave it.
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.input = Some(bytes.into());
        self
    }

    /// Capture stdout on its own pipe within `cap`. Undoes
    /// [`combined`](Self::combined); stderr keeps its cap, or the default.
    pub fn stdout(mut self, cap: Cap) -> Self {
        self.output = Output::Separate {
            stdout: cap,
            stderr: self.separate_stderr(),
        };
        self
    }

    /// Capture stderr on its own pipe within `cap`. Undoes
    /// [`combined`](Self::combined); stdout keeps its cap, or the default.
    pub fn stderr(mut self, cap: Cap) -> Self {
        self.output = Output::Separate {
            stdout: self.separate_stdout(),
            stderr: cap,
        };
        self
    }

    /// Capture stdout and stderr as one interleaved log on a single pipe,
    /// within `cap`. The log is returned in [`Outcome::stdout`], and
    /// [`Outcome::stderr`] is empty and complete.
    pub fn combined(mut self, cap: Cap) -> Self {
        self.output = Output::Combined(cap);
        self
    }

    /// How long the group has between the polite stop and the final `SIGKILL`
    /// sweep at the deadline or on a held stop signal. The wait ends when the
    /// leader exits or the grace expires; the run then attempts the sweep and
    /// waits up to 2 s for the leader before a nonblocking reap, unless
    /// `ECHILD` already showed the leader was reaped elsewhere. Check
    /// [`Outcome::swept`] to verify cleanup. A grace, like a deadline, longer
    /// than about ten years is treated as ten years.
    /// The grace is measured with the same clock as the deadline.
    pub fn grace(mut self, grace: Duration) -> Self {
        self.grace = grace;
        self
    }

    /// Split this run into one that can be stopped and the handle that stops
    /// it. The two belong together: a handle cannot reach another run.
    ///
    /// ```no_run
    /// use cw_supervise::{Finish, Run};
    /// use std::process::Command;
    /// use std::time::Duration;
    ///
    /// # fn main() -> Result<(), cw_supervise::Error> {
    /// let (run, handle) = Run::new(Command::new("make"), Duration::from_secs(600)).stoppable();
    /// std::thread::spawn(move || {
    ///     std::thread::sleep(Duration::from_secs(5)); // whatever decides to stop it
    ///     let _in_time = handle.stop();
    /// });
    /// match run.run()? {
    ///     Finish::Ended(outcome) => println!("ended: {:?}", outcome.end),
    ///     Finish::Stopped(stopped) => println!("stopped; started: {}", stopped.started),
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn stoppable(self) -> (StoppableRun, StopHandle) {
        StoppableRun::new(self)
    }

    /// Start and supervise a child. For a spawned child, attempt a final sweep
    /// and bounded reap; on the normal path, also drain output. A shared
    /// collector retains late leaders (see [`Outcome::swept`]). If a stop
    /// signal is already held, return [`End::Interrupted`] without starting a
    /// child.
    ///
    /// # Errors
    ///
    /// [`Error::Spawn`], keeping the program and the operating-system error,
    /// when the child or its supervision could not be started (including
    /// signal handling, pipes, threads and collector capacity), or when
    /// a required exit status could not be collected. A full collector
    /// returns [`std::io::ErrorKind::WouldBlock`] before spawn. A pre-spawn
    /// error has no group to sweep. After spawn, a final sweep and bounded
    /// reap are attempted before returning an error, but cleanup may remain
    /// unverified and a pending leader transfers to the shared collector.
    /// An error carries no [`Outcome::swept`] result.
    /// [`Error::Unsupported`] on a platform other than Linux and macOS.
    pub fn run(self) -> Result<Outcome, Error> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            supervise::run(self, &Unstoppable).map(|finished| match finished {
                Finished::Ended(outcome) => outcome,
                Finished::Stopped(never, _) => match never {},
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            drop(self);
            Err(Error::Unsupported)
        }
    }
}

/// The arguments, the variables' values and the input can be private, so none
/// of them is shown.
impl fmt::Debug for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let set: Vec<_> = self
            .command
            .get_envs()
            .filter_map(|(name, value)| value.map(|_| name))
            .collect();
        let removed: Vec<_> = self
            .command
            .get_envs()
            .filter_map(|(name, value)| value.is_none().then_some(name))
            .collect();
        f.debug_struct("Run")
            .field("program", &self.command.get_program())
            .field("args", &self.command.get_args().len())
            .field("env_set", &set)
            .field("env_removed", &removed)
            .field("deadline", &self.deadline)
            .field("grace", &self.grace)
            .field("output", &self.output)
            .field("input_len", &self.input.as_ref().map(Vec::len))
            .finish_non_exhaustive()
    }
}

/// Where the child's output goes.
#[derive(Clone, Copy, Debug)]
enum Output {
    /// Each stream on its own pipe, each with its own cap.
    Separate { stdout: Cap, stderr: Cap },
    /// Both streams on one pipe, as one interleaved log.
    Combined(Cap),
}
