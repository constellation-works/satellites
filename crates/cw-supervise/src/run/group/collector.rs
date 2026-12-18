//! Reserve a place for a possible late exit before creating a child.

use std::io;
use std::process::Child;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::collected;
use crate::signal::MaskGuard;

const FREE: u8 = 0;

const RESERVED: u8 = 1;

const PENDING: u8 = 2;

const CAPACITY: usize = 64;

static SLOTS: [Slot; CAPACITY] = [const { Slot::new() }; CAPACITY];

static WORKER: OnceLock<io::Result<JoinHandle<()>>> = OnceLock::new();

/// Only the reserving caller writes the child, only the worker takes it.
/// State transitions provide exclusive access before either locks the cell,
/// so neither ever waits for the other to release a lock.
struct Slot {
    state: AtomicU8,
    child: Mutex<Option<Child>>,
}

impl Slot {
    const fn new() -> Self {
        Self {
            state: AtomicU8::new(FREE),
            child: Mutex::new(None),
        }
    }

    fn reserve(&self) -> bool {
        self.state
            .compare_exchange(FREE, RESERVED, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }

    /// One nonblocking attempt per pass. Report whether to keep polling.
    fn poll(&self) -> bool {
        if self.state.load(Ordering::Acquire) != PENDING {
            return false;
        }
        let mut child = self.child.lock().unwrap_or_else(PoisonError::into_inner);
        if child
            .as_mut()
            .is_some_and(|child| !collected(&child.try_wait()))
        {
            return true;
        }
        *child = None;
        drop(child);
        self.state.store(FREE, Ordering::Release);
        false
    }
}

pub(in crate::run) struct Reservation {
    slot: &'static Slot,
    worker: &'static thread::Thread,
    transferred: bool,
}

impl Reservation {
    pub(in crate::run) fn new() -> io::Result<Self> {
        let worker = WORKER
            .get_or_init(spawn_worker)
            .as_ref()
            .map_err(|error| io::Error::new(error.kind(), error.to_string()))?;
        if worker.is_finished() {
            return Err(io::Error::other("child collector stopped"));
        }
        #[cfg(test)]
        let slots = super::tests::group::RANGE.with(|range| {
            let (start, end) = range.get();
            &SLOTS[start..end]
        });
        #[cfg(not(test))]
        let slots = &SLOTS;
        Self::reserve(slots, worker.thread())
    }

    fn reserve(slots: &'static [Slot], worker: &'static thread::Thread) -> io::Result<Self> {
        let slot = slots
            .iter()
            .find(|slot| slot.reserve())
            .ok_or_else(|| io::Error::new(io::ErrorKind::WouldBlock, "child collector full"))?;
        Ok(Self {
            slot,
            worker,
            transferred: false,
        })
    }

    pub(super) fn transfer(&mut self, mut child: Child) {
        // An early return may have left pipes in the handle.
        drop(child.stdin.take());
        drop(child.stdout.take());
        drop(child.stderr.take());
        *self
            .slot
            .child
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(child);
        self.transferred = true;
        self.slot.state.store(PENDING, Ordering::Release);
        self.worker.unpark();
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.transferred {
            self.slot.state.store(FREE, Ordering::Release);
        }
    }
}

fn spawn_worker() -> io::Result<JoinHandle<()>> {
    let _mask = MaskGuard::block_all()?;
    thread::Builder::new()
        .name(String::from("cw-supervise-reap"))
        .spawn(collect)
}

fn collect() {
    loop {
        let mut pending = false;
        for slot in &SLOTS {
            pending |= slot.poll();
        }
        // Unpark tokens also cover transfers between the scan and park.
        thread::park_timeout(if pending {
            super::POLL_MAX
        } else {
            Duration::from_secs(60)
        });
    }
}
