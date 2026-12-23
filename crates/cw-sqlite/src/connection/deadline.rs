//! The lock wait, by the clock.

use rusqlite::Connection;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// How long the busy handler sleeps before each retry, by how many times it
/// has already been called for the same lock: short, so that the last sleep
/// ends close to the deadline. Past the end, the last step repeats.
const STEPS_MS: [u64; 5] = [1, 2, 4, 8, 16];

/// The longest lock wait, as SQLite's `busy_timeout` capped it: `i32::MAX`
/// milliseconds, about 24.8 days. A longer wait is cut to this, so no wait
/// is unbounded.
const LONGEST: Duration = Duration::from_millis(i32::MAX as u64);

/// The moment one call stops waiting for another connection: its lock wait
/// after the call started, by [`Instant`]. Every wait in the call that goes
/// through the busy handler shares it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Deadline {
    /// When the call started.
    started: Instant,
    /// The lock wait, at most [`LONGEST`]. What is left is this less the
    /// time elapsed, so no deadline can overflow the clock.
    wait: Duration,
}

impl Deadline {
    /// `wait` from now, at most [`LONGEST`].
    pub(crate) fn after(wait: Duration) -> Self {
        Self {
            started: Instant::now(),
            wait: wait.min(LONGEST),
        }
    }

    /// What is left of the wait; zero once the deadline has passed.
    pub(crate) fn left(self) -> Duration {
        self.left_at(Instant::now())
    }

    /// Whether the deadline has passed.
    pub(crate) fn passed(self) -> bool {
        self.left().is_zero()
    }

    /// Sleep one backoff step for `attempt`, ending no later than the deadline.
    /// Returns `false` without sleeping once the deadline has passed.
    pub(crate) fn sleep_retry(self, attempt: u32) -> bool {
        self.wait_once(
            usize::try_from(attempt).ok(),
            Instant::now(),
            std::thread::sleep,
        )
    }

    /// Make this deadline `conn`'s busy handler, in place of SQLite's own.
    ///
    /// SQLite's default handler counts its planned sleeps against
    /// `busy_timeout` and never reads the clock, so on a loaded host every
    /// overslept step adds to the wait. This one reads the clock before each
    /// sleep, sleeps no further than the deadline, and gives up once it has
    /// passed. The closure owns the deadline and the connection owns the
    /// closure: `rusqlite` stores it as the connection's client data, which
    /// SQLite frees when the connection closes or the handler is replaced.
    /// Nothing else here sets `busy_timeout`, which would replace it.
    pub(crate) fn install(self, conn: &mut Connection) -> rusqlite::Result<()> {
        conn.busy_handler(Some(move |count: i32| {
            self.wait_once(
                usize::try_from(count).ok(),
                Instant::now(),
                std::thread::sleep,
            )
        }))
    }

    /// Run `work` with no busy handler, so a statement that meets a lock
    /// fails at once and holds nothing while the caller waits, then install
    /// this deadline again.
    pub(crate) fn without_waiting<T>(
        self,
        conn: &mut Connection,
        work: impl FnOnce(&Connection) -> T,
    ) -> rusqlite::Result<T> {
        conn.busy_handler(None::<fn(i32) -> bool>)?;
        let value = work(conn);
        self.install(conn)?;
        Ok(value)
    }

    fn left_at(self, now: Instant) -> Duration {
        self.wait.saturating_sub(now.duration_since(self.started))
    }

    /// Both SQLite busy callbacks and explicit checkpoint retries spend the same budget.
    fn wait_once(self, index: Option<usize>, now: Instant, sleep: impl FnOnce(Duration)) -> bool {
        sleep_step(self.left_at(now), index, sleep)
    }
}

/// The busy handler of an owned [`super::Writer`]: each SQLite lock wait
/// (`count == 0`) gets a fresh clock-bounded `lock_wait`, except while a crate
/// call on the writer has paused it to do its waiting itself.
pub(crate) struct WaitSwitch {
    /// While set, the handler gives up at once.
    paused: Arc<AtomicBool>,
}

impl WaitSwitch {
    /// Install a per-wait clock-bounded busy handler on `conn` and return the
    /// switch that lets crate calls on `&Writer` pause it.
    pub(crate) fn install(wait: Duration, conn: &mut Connection) -> rusqlite::Result<Self> {
        let wait = wait.min(LONGEST);
        let paused = Arc::new(AtomicBool::new(false));
        let shared = Arc::clone(&paused);
        let mut started = Instant::now();
        conn.busy_handler(Some(move |count: i32| {
            if shared.load(Ordering::Relaxed) {
                return false;
            }
            if count == 0 {
                started = Instant::now();
            }
            let left = wait.saturating_sub(started.elapsed());
            sleep_step(left, usize::try_from(count).ok(), std::thread::sleep)
        }))?;
        Ok(Self { paused })
    }

    /// Make every statement that meets a lock fail at once, until the
    /// returned guard drops.
    pub(crate) fn pause(&self) -> Paused<'_> {
        self.paused.store(true, Ordering::Relaxed);
        Paused(self)
    }
}

impl fmt::Debug for WaitSwitch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WaitSwitch").finish_non_exhaustive()
    }
}

/// Lets [`WaitSwitch`] wait again when dropped, on success, error or unwind.
pub(crate) struct Paused<'a>(&'a WaitSwitch);

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        self.0.paused.store(false, Ordering::Relaxed);
    }
}

/// Sleep one step for retry `index`, capped at `left`; returns `false` when
/// `left` is zero.
fn sleep_step(left: Duration, index: Option<usize>, sleep: impl FnOnce(Duration)) -> bool {
    if left.is_zero() {
        return false;
    }
    let step = index
        .and_then(|position| STEPS_MS.get(position))
        .or(STEPS_MS.last())
        .copied()
        .unwrap_or(1);
    sleep(Duration::from_millis(step).min(left));
    true
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::Deadline;

    #[test]
    fn busy_retries_charge_elapsed_time_even_after_oversleep_or_a_count_reset() {
        // Independent samples of setup and late wakes at the handler boundary.
        // SQLite resets count for a new lock, but the call deadline stands.
        let deadline = Deadline::after(Duration::from_millis(80));
        for (elapsed_ms, count, expected_ms) in [
            (5, 0, Some(1)),
            (63, 5, Some(16)),
            (76, 6, Some(4)),
            (79, 0, Some(1)),
            (80, 1, None),
            (195, 0, None),
        ] {
            let now = deadline.started + Duration::from_millis(elapsed_ms);
            let mut requested = None;
            let retry = deadline.wait_once(Some(count), now, |delay| requested = Some(delay));
            assert_eq!(retry, expected_ms.is_some(), "elapsed {elapsed_ms} ms");
            assert_eq!(
                requested,
                expected_ms.map(Duration::from_millis),
                "elapsed {elapsed_ms} ms"
            );
        }
    }
}
