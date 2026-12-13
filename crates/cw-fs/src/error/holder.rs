//! The lock-holder details reported with a lock timeout.

use std::fmt;

/// Who holds a lock, as the holder recorded it.
///
/// A waiter names the holder only while the process that wrote the record
/// is alive. On Linux that is checked against the process's start time, so
/// an exited process, a zombie, a reused pid or a record without a start
/// time is not named. Elsewhere on Unix only the pid's existence is checked:
/// a zombie, or an unrelated process that reused the pid, may be named.
/// Native Windows names no holder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    /// The holder's process id.
    pub pid: u32,
    /// When it took the lock, as an RFC 3339 timestamp in UTC.
    pub time: String,
    /// What it said it was doing, cut at a character boundary when the whole
    /// record would not fit in 4096 bytes.
    pub label: String,
}

impl fmt::Display for Holder {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "pid {} ({}) since {}",
            self.pid, self.label, self.time
        )
    }
}
