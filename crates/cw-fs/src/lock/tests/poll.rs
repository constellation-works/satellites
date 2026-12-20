//! A public acquire can finish late even when its last attempt started in time.

use std::cell::Cell;
use std::fs::TryLockError;
use std::time::Duration;

use crate::lock::poll;

#[test]
fn only_the_initial_lock_attempt_may_start_with_no_time_left() {
    let tick = Duration::from_millis(1);
    let zero = Duration::ZERO;
    // The lock becomes available during the first sleep. An admitted retry
    // takes two more ticks to finish, crossing even the longest deadline.
    for (wait, oversleep, expected_starts) in [
        (zero, zero, &[zero][..]),
        (tick, zero, &[zero]),
        (tick * 2, tick * 2, &[zero]),
        (tick * 2, zero, &[zero, tick]),
    ] {
        let now = Cell::new(zero);
        let mut starts = Vec::new();
        let result = poll::acquire(
            wait,
            || {
                starts.push(now.get());
                if starts.len() == 1 {
                    return Err(TryLockError::WouldBlock);
                }
                now.set(now.get() + tick * 2);
                Ok(())
            },
            || now.get(),
            |pause| now.set(now.get() + pause + oversleep),
        );

        assert_eq!(
            starts, expected_starts,
            "wait {wait:?}, oversleep {oversleep:?}"
        );
        if expected_starts.len() == 1 {
            assert!(
                matches!(result, Err(TryLockError::WouldBlock)),
                "{result:?}"
            );
        } else {
            assert!(result.is_ok(), "{result:?}");
        }
    }
}
