//! Backoff and retry deadlines for advisory locks.

use std::fs::TryLockError;
use std::time::Duration;

/// The first pause between attempts while the lock is held elsewhere.
const FIRST_POLL: Duration = Duration::from_millis(1);

/// The longest pause between attempts.
const LONGEST_POLL: Duration = Duration::from_millis(20);

/// Try once even with no budget. Return `WouldBlock` when no retry can start.
pub(super) fn acquire(
    wait: Duration,
    mut attempt: impl FnMut() -> Result<(), TryLockError>,
    elapsed: impl Fn() -> Duration,
    mut sleep: impl FnMut(Duration),
) -> Result<(), TryLockError> {
    let remaining = || wait.checked_sub(elapsed()).filter(|left| !left.is_zero());
    let mut pause = FIRST_POLL;
    loop {
        match attempt() {
            Err(TryLockError::WouldBlock) => {}
            Ok(()) => return Ok(()),
            Err(error @ TryLockError::Error(_)) => return Err(error),
        }
        let Some(left) = remaining() else {
            return Err(TryLockError::WouldBlock);
        };
        sleep(pause.min(left));
        pause = pause.saturating_mul(2).min(LONGEST_POLL);
        // The lock may have become available while we slept past the deadline.
        if remaining().is_none() {
            return Err(TryLockError::WouldBlock);
        }
    }
}
