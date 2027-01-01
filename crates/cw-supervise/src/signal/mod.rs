//! Hold default stop signals while a supervised group may still be live.

mod action;
mod mask;
#[cfg(test)]
mod tests;

use rustix::process::{Signal, getpid, kill_process};
use std::io;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::stop_signal::StopSignal;

pub(crate) use mask::MaskGuard;

const HELD: [(Signal, StopSignal); 3] = [
    (Signal::INT, StopSignal::Interrupt),
    (Signal::TERM, StopSignal::Terminate),
    (Signal::HUP, StopSignal::Hangup),
];

/// The most recent held signal, or 0. Integer atomics are lock-free.
static PENDING: AtomicI32 = AtomicI32::new(0);

static STATE: Mutex<State> = Mutex::new(State {
    live: 0,
    previous: [None; HELD.len()],
});

struct State {
    live: usize,
    previous: [Option<libc::sigaction>; HELD.len()],
}

impl State {
    fn install(&mut self) -> io::Result<()> {
        for ((signal, _), previous) in HELD.into_iter().zip(&mut self.previous) {
            let current = action::query(signal)?;
            if current.sa_sigaction != libc::SIG_DFL {
                continue;
            }
            let mut ours = current;
            ours.sa_sigaction = record as extern "C" fn(libc::c_int) as libc::sighandler_t;
            ours.sa_flags = libc::SA_RESTART;
            action::empty_mask(&mut ours.sa_mask)?;
            // SAFETY: `record` is an `extern "C"` function of one argument, as
            // flags without `SA_SIGINFO` name, and it only stores to a
            // lock-free atomic. A function item is valid for the process.
            *previous = Some(unsafe { action::replace(signal, &ours) }?);
        }
        Ok(())
    }

    /// Called under the state lock so a new run cannot install a handler
    /// before the recorded signal is sent again.
    fn restore_and_deliver(&mut self) -> Option<StopSignal> {
        for ((signal, _), previous) in HELD.into_iter().zip(&mut self.previous) {
            if let Some(previous) = previous.take() {
                // SAFETY: the action libc returned when ours replaced it.
                let _ = unsafe { action::replace(signal, &previous) };
            }
        }
        let (signal, stop) = held_signal(PENDING.swap(0, Ordering::SeqCst))?;
        let _ = kill_process(getpid(), signal);
        Some(stop)
    }
}

/// The first live run installs the handlers. The last restores the actions
/// and sends the held signal again after runs that spawned a child have
/// attempted their final group sweep and bounded leader reap, and drained
/// output on the normal path. A pre-spawn interruption or error releases any
/// acquired hold without a child to sweep or reap. A leader still pending after
/// the reap wait has transferred to the background collector and may outlive
/// this signal-hold boundary.
pub(super) struct Hold {
    active: bool,
}

impl Hold {
    pub(super) fn new() -> io::Result<Self> {
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        if state.live == 0
            && let Err(error) = state.install()
        {
            let _ = state.restore_and_deliver();
            return Err(error);
        }
        state.live += 1;
        Ok(Self { active: true })
    }

    fn release(&mut self) -> Option<StopSignal> {
        if !std::mem::take(&mut self.active) {
            return None;
        }
        let mut state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        state.live -= 1;
        if state.live == 0 {
            state.restore_and_deliver()
        } else {
            pending()
        }
    }

    /// End the run's hold and report a signal that arrived during cleanup.
    pub(super) fn finish(mut self) -> Option<StopSignal> {
        self.release()
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

/// The signal the watcher should stop for, if any.
pub(super) fn pending() -> Option<StopSignal> {
    held_signal(PENDING.load(Ordering::SeqCst)).map(|(_, signal)| signal)
}

fn held_signal(raw: libc::c_int) -> Option<(Signal, StopSignal)> {
    HELD.into_iter().find(|(signal, _)| signal.as_raw() == raw)
}

extern "C" fn record(raw: libc::c_int) {
    PENDING.store(raw, Ordering::SeqCst);
}
