//! The lock-holder details reported with a lock timeout.

use std::fmt::{self, Write as _};

/// Who holds a lock, as the holder recorded it.
///
/// A waiter names the holder only while the process that wrote the record
/// is alive. On Linux that is checked against the process's start time, so
/// an exited process, a zombie, a reused pid or a record without a start
/// time is not named. Elsewhere on Unix only the pid's existence is checked:
/// a zombie, or an unrelated process of this user that reused the pid, may be
/// named. Native Windows names no holder.
///
/// Its [`Display`](fmt::Display) form escapes control characters in the time
/// and the label; the fields hold them as recorded.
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
            self.pid,
            Escaped(&self.label),
            Escaped(&self.time)
        )
    }
}

/// Text with its control characters escaped, so that printing it cannot move
/// a terminal's cursor or start a new line.
struct Escaped<'a>(&'a str);

impl fmt::Display for Escaped<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for character in self.0.chars() {
            if character.is_control() {
                write!(formatter, "{}", character.escape_default())?;
            } else {
                formatter.write_char(character)?;
            }
        }
        Ok(())
    }
}
