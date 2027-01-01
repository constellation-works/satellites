//! Run a child process within bounds: in its own process group, with a
//! required deadline, a polite stop at the deadline, on request or when the
//! watcher sees a held signal, a final group-sweep attempt and bounded leader
//! reap for a spawned child, and capped output.
//!
//! ```no_run
//! use cw_supervise::{Cap, End, Run, env};
//! use std::process::Command;
//! use std::time::Duration;
//!
//! # fn main() -> Result<(), cw_supervise::Error> {
//! let mut command = Command::new("git");
//! command.args(["status", "--porcelain"]);
//! env::allow(&mut command, &["PATH", "HOME", "LANG"]);
//!
//! let outcome = Run::new(command, Duration::from_secs(30))
//!     .stdout(Cap::truncate(1 << 20))
//!     .stderr(Cap::truncate(64 << 10))
//!     .run()?;
//! match outcome.end {
//!     End::Exited(status) if status.success() => {}
//!     End::Exited(_) | End::TimedOut | End::OutputLimit | End::Interrupted(_) => {
//!         // The stderr of a failed or hung child is the diagnosis.
//!         let _diagnosis = String::from_utf8_lossy(&outcome.stderr.bytes);
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! - [`run`](mod@run): [`Run`], the builder, and what a run returns: an
//!   [`Outcome`] with its [`End`] and each stream's [`Captured`] bytes, each
//!   kept within a [`Cap`]. [`Run::stoppable`] adds a [`StopHandle`] with which
//!   another thread stops that one run.
//! - [`env`](mod@env): clear a command's environment and pass only named variables.
//! - [`error`]: the [`Error`] a run fails with, which is only a failure to
//!   start or supervise the child, or an unsupported platform. A timeout,
//!   an output overflow and an interruption carry what was captured.
//!
//! # What the crate guarantees
//!
//! - **The crate isolates the child.** It puts the child in a new process
//!   group and sets all three stdio handles itself, so a caller cannot forget
//!   either. Program, arguments, environment, working directory and inherited
//!   descriptors stay the caller's; the crate closes no descriptor.
//! - **When the watcher sees a deadline, an accepted [`StopHandle::stop`] or a
//!   held stop signal** it attempts
//!   `SIGTERM` followed by `SIGCONT`, waits up to the grace (ending early once
//!   the leader exits), then attempts a `SIGKILL` sweep followed by a bounded
//!   leader wait and, unless `ECHILD` already showed the leader was reaped
//!   elsewhere, a nonblocking reap.
//! - **The supervisor holds default stop signals.** During a run,
//!   `SIGINT`, `SIGTERM` and `SIGHUP` with default actions are recorded. A
//!   signal already recorded at a pre-spawn check prevents that run from
//!   starting a child. A signal recorded after the final check can still arrive
//!   before `spawn`, so that run may start a child. For a spawned run, the
//!   watcher triggers a polite stop when it sees the held signal. A signal first
//!   recorded after the watcher returns, including during sweeping or draining,
//!   can change an exit or output-limit result to `Interrupted` without
//!   triggering a polite stop; a timeout already triggered one. A run that
//!   spawned a child releases its hold after its final group-sweep attempt and
//!   bounded leader reap; on the normal path it also drains output for up to
//!   2 s before release. A pre-spawn interruption or error releases any acquired
//!   hold without a child to sweep or reap. When the last live run releases its
//!   hold, the supervisor restores the previous actions and sends the recorded
//!   signal to its own process. When several arrive while runs are live, the
//!   last one recorded is the one sent again. A run whose pre-spawn check or
//!   watcher saw a signal reports that one, even if another arrives later; a
//!   run that first sees a signal as it releases its hold reports the last one
//!   recorded by then. A leader still pending after the reap wait has
//!   transferred to the background collector and can outlive the boundary. If
//!   the process continues and the run returns [`End::Interrupted`], the caller
//!   should treat it as failed without retrying.
//! - **Every spawned child gets a final sweep attempt**, a clean exit
//!   included: `SIGKILL` to the group while its leader is unreaped, then a
//!   bounded wait and, unless `ECHILD` already showed the leader was reaped
//!   elsewhere, a nonblocking reap. No group signal is sent after the
//!   reap, so a reused process id is never hit. A drop guard attempts the same
//!   sweep and bounded reap on a panic or an early return. For a returned
//!   outcome for a spawned child, [`Outcome::swept`] is true when nothing but
//!   the leader was left in the group (see the limits for how each platform
//!   tells) and the leader was reaped. It is also true when a held signal
//!   prevented spawn. A
//!   still-pending leader transfers to the collector, and later collection
//!   cannot change the outcome.
//! - **Output is never lost silently.** After the sweep attempt and bounded
//!   reap, the normal path gives the readers up to 2 s to reach end of file.
//!   A stream whose pipe is still held is returned with what was read and
//!   `complete: false`. The held pipe does not change `End`, so `End::Exited`
//!   still carries the real status.
//!
//! # Limits
//!
//! - A descendant that calls `setsid` or `setpgid`, or daemonizes, has left
//!   the group and is not swept, and does not make [`Outcome::swept`] false; a
//!   pipe it still holds is reported with `complete: false`. A leader that
//!   moved to another group is reported unswept.
//!   A stopped group member is continued during the polite stop so it can
//!   act on the pending `SIGTERM`. A running member can observe `SIGCONT`
//!   if it handles that signal.
//! - A `pre_exec` hook of the caller's that changes the child's group or
//!   session runs after the crate set the group, and undoes the isolation.
//! - `SIGKILL`, a crash or the default action of `SIGQUIT` can end the
//!   supervising process before it cleans up. An ignored or custom-handled
//!   stop signal keeps the caller's action.
//! - Such a descendant can also keep a reader thread (and a stdin writer
//!   thread, if it holds stdin without reading), with its pipe, after the run
//!   has returned. A reader keeps none of what it reads by then: under a
//!   truncating cap it reads on and discards until the pipe closes, and under
//!   a killing cap it closes the pipe at the next bytes it reads. The crate is
//!   sized for a command-line tool, where the process exits soon after; a
//!   long-lived caller that runs children which escape their group pays a
//!   thread and a descriptor per escaped pipe.
//! - The grace after `SIGTERM` waits at most the configured duration and ends
//!   early when the leader exits. The run then attempts a final `SIGKILL`
//!   sweep, waits up to 2 s for the leader and, unless `ECHILD` already
//!   showed the leader was reaped elsewhere, tries a nonblocking reap;
//!   [`Outcome::swept`] reports whether cleanup was verified.
//! - Each run reserves one of 64 slots before spawn, and gives it up as soon
//!   as its leader is collected. A full pool fails
//!   with [`Error::Spawn`] ([`std::io::ErrorKind::WouldBlock`]). One worker
//!   serves the process lifetime. If startup fails, supervision stays
//!   unavailable for this process.
//! - After the final `SIGKILL` attempt the caller waits up to 2 s and,
//!   unless `ECHILD` already showed the leader was reaped elsewhere, tries
//!   a nonblocking reap even if the exit probe missed. The worker
//!   retains pending children and polls without signalling until collection
//!   or process exit. Each stalled child keeps its slot. Unverified cleanup
//!   leaves [`Outcome::swept`] false. A missing required status fails the run
//!   with [`Error::Spawn`].
//! - On macOS a group signal does not reach a child whose fork is not
//!   finished, so the run decides by the kernel's list of the group's members:
//!   [`Outcome::swept`] is true only when the exited, unreaped leader is the
//!   only one. While others remain it signals the group again, within the same
//!   2 s it waits for the leader. A member this process may not signal makes
//!   `swept` false, and so does a killed member that its own parent, outside
//!   the group, has not reaped. On Linux a `SIGKILL` that the group took is
//!   enough, and a successful signal can leave members alive that this process
//!   may not signal.
//! - A deadline or grace longer than about ten years is treated as ten
//!   years, so every run reaches `SIGKILL`.
//!
//! # Preconditions
//!
//! - Set the process actions for `SIGINT`, `SIGTERM` and `SIGHUP` before
//!   starting supervised runs. Change those actions only when no runs are
//!   live.
//! - A host that takes those signals with `sigwait` or `signalfd` keeps
//!   them, and runs do not see them.
//! - `SIGPIPE` is ignored, as Rust programs leave it. With the default action
//!   restored, a child that stops reading its input ends the supervising
//!   process.
//! - The calling process reaps its children only through this crate: no
//!   other thread waits on any child (`wait`, `waitpid(-1, ..)`, a global
//!   child reaper), and `SIGCHLD` is neither ignored nor set with
//!   `SA_NOCLDWAIT`. The crate signals the group only while the leader is
//!   unreaped, and only this crate's own wait guarantees that; a reaper
//!   elsewhere could let a signal reach a reused process group id. When the
//!   crate sees the leader was reaped elsewhere it sends nothing more, and a
//!   run that needs the exit status fails with [`Error::Spawn`].
//!
//! # Platforms
//!
//! Linux and macOS. On any other platform every run returns
//! [`Error::Unsupported`]; there is no weaker fallback that would let a
//! caller believe a group was swept.
//!
//! The crate uses `libc` for POSIX signal actions and masks in `signal/` and
//! for macOS group membership in `run/group/darwin.rs`.

#![deny(unsafe_code)]

pub mod env;
pub mod error;
pub mod run;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(
    unsafe_code,
    reason = "POSIX signal actions and masks require the libc boundary"
)]
mod signal;
mod stop_signal;

pub use error::Error;
pub use run::{
    Cap, Captured, End, Finish, Outcome, Overflow, Run, StopHandle, StoppableRun, Stopped,
};
pub use stop_signal::StopSignal;
