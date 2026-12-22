//! A source of the current time that a test can pin.

use time::OffsetDateTime;

use super::timestamp::{TimestampError, format_rfc3339};

/// Where the current time comes from.
///
/// A program builds [`Clock::system`] once, at its edge, and hands it down;
/// a test hands down [`Clock::fixed`] instead. Cheap to clone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    source: Source,
}

impl Clock {
    /// The operating system's clock, read at each [`Clock::now`].
    #[must_use]
    pub fn system() -> Self {
        Self {
            source: Source::System,
        }
    }

    /// A clock that always answers `at`, in UTC. It never advances.
    ///
    /// # Panics
    ///
    /// When `at` in UTC is outside the years the `time` crate holds, which an
    /// offset can bring about at either end of them.
    #[must_use]
    pub fn fixed(at: OffsetDateTime) -> Self {
        Self {
            source: Source::Fixed(at.to_offset(time::UtcOffset::UTC)),
        }
    }

    /// The current time, in UTC.
    ///
    /// The system clock is wall-clock time: it can be set, and can answer an
    /// earlier time than it did before. Do not measure durations with it.
    #[must_use]
    pub fn now(&self) -> OffsetDateTime {
        match self.source {
            Source::System => OffsetDateTime::now_utc(),
            Source::Fixed(at) => at,
        }
    }

    /// The current time as an RFC 3339 timestamp in UTC.
    ///
    /// # Errors
    ///
    /// [`TimestampError::Format`] when the time is outside the years RFC 3339
    /// can write (0 to 9999). A clock pinned to what
    /// [`parse_rfc3339`](super::parse_rfc3339) returned is always inside them.
    pub fn now_rfc3339(&self) -> Result<String, TimestampError> {
        format_rfc3339(self.now())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    System,
    Fixed(OffsetDateTime),
}
