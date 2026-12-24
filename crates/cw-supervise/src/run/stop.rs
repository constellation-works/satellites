//! Stopping one run from another thread.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::supervise::{self, Finished};
use super::{Captured, Outcome, Run};
use crate::Error;

/// Neither side has decided.
const OPEN: u8 = 0;

/// A stop was asked for in time.
const REQUESTED: u8 = 1;

/// The run came to its end first, or is gone.
const CLOSED: u8 = 2;

/// How a [`StoppableRun`] finished.
///
/// Exhaustive on purpose: a run came to an end of its own or it was stopped,
/// and there is no third way.
#[derive(Debug)]
#[must_use]
pub enum Finish {
    /// No stop was accepted, and this is what [`Run::run`] would have
    /// returned. Also when a real stop signal reached the process, which goes
    /// before a [`StopHandle::stop`]: the end is then
    /// [`End::Interrupted`](crate::End::Interrupted).
    Ended(Outcome),
    /// A [`StopHandle::stop`] ended the run.
    Stopped(Stopped),
}

/// What a stopped run leaves.
///
/// It has no exit status, also when the child ended by itself between the
/// accepted stop and the signal.
#[derive(Debug)]
#[non_exhaustive]
#[must_use]
pub struct Stopped {
    /// Whether a child was started. `false` when the stop came before that:
    /// the captures are then empty and [`swept`](Self::swept) is `true`.
    pub started: bool,
    /// As [`Outcome::stdout`].
    pub stdout: Captured,
    /// As [`Outcome::stderr`].
    pub stderr: Captured,
    /// As [`Outcome::swept`]. `true` also when no child was started.
    pub swept: bool,
}

/// A [`Run`] that a [`StopHandle`] can stop. Made by [`Run::stoppable`].
#[must_use = "a StoppableRun does nothing until `run` is called"]
pub struct StoppableRun {
    run: Run,
    switch: Switch,
}

impl StoppableRun {
    pub(super) fn new(run: Run) -> (Self, StopHandle) {
        let state = Arc::new(AtomicU8::new(OPEN));
        let handle = StopHandle {
            state: Arc::clone(&state),
        };
        let switch = Switch { state };
        (Self { run, switch }, handle)
    }

    /// Start and supervise the child as [`Run::run`] does, until it ends or
    /// the handle stops it.
    ///
    /// After an accepted stop the group gets what it gets at the deadline:
    /// `SIGTERM` and `SIGCONT`, up to the [grace](Run::grace) to exit, then
    /// the final `SIGKILL` sweep. This returns only after that sweep; see
    /// [`Stopped::swept`]. While the child runs, the run looks for a stop at
    /// least every 20 ms, so `SIGTERM` follows an accepted stop within 20 ms
    /// plus the time the system takes to schedule this thread.
    ///
    /// # Errors
    ///
    /// As [`Run::run`]. A stop does not change an error that comes before it
    /// took effect.
    pub fn run(self) -> Result<Finish, Error> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            supervise::run(self.run, &self.switch).map(|finished| match finished {
                Finished::Ended(outcome) => Finish::Ended(outcome),
                Finished::Stopped(_, stopped) => Finish::Stopped(stopped),
            })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            self.run.run().map(Finish::Ended)
        }
    }
}

impl fmt::Debug for StoppableRun {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("StoppableRun").field(&self.run).finish()
    }
}

/// Stops the one run it was made with, from any thread. Made by
/// [`Run::stoppable`].
///
/// A clone stops the same run. Dropping a handle stops nothing.
#[derive(Clone)]
pub struct StopHandle {
    state: Arc<AtomicU8>,
}

impl StopHandle {
    /// Ask the run to stop, and return at once: this takes no lock and does
    /// not wait for the child to be gone.
    ///
    /// `true` says that the request came in time: the run had not come to an
    /// end of its own. It then returns [`Finish::Stopped`], also when the
    /// child exits by itself before the signal reaches it. Two things go
    /// before a request in time: a real stop signal to this process, which
    /// makes it [`Finish::Ended`] with
    /// [`End::Interrupted`](crate::End::Interrupted), and an [`Error`].
    ///
    /// `false` says that the request came too late and changed nothing: the
    /// run had ended or failed, or was dropped without being run.
    ///
    /// Asking again, here or through a clone, gives the first answer. A
    /// request before the run starts is in time, and no child is started.
    pub fn stop(&self) -> bool {
        match self
            .state
            .compare_exchange(OPEN, REQUESTED, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => true,
            Err(state) => state == REQUESTED,
        }
    }
}

impl fmt::Debug for StopHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StopHandle").finish_non_exhaustive()
    }
}

/// The run's side of a [`StopHandle`]. Dropping it closes it, so a handle
/// that outlives a failed or never started run is told that it is too late.
pub(super) struct Switch {
    state: Arc<AtomicU8>,
}

impl Switch {
    /// Whether a stop was accepted.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn requested(&self) -> bool {
        self.state.load(Ordering::SeqCst) == REQUESTED
    }

    /// Refuse every later request, and return whether one was accepted before.
    pub(super) fn close(&self) -> bool {
        self.state
            .compare_exchange(OPEN, CLOSED, Ordering::SeqCst, Ordering::SeqCst)
            .is_err_and(|state| state == REQUESTED)
    }
}

impl Drop for Switch {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
