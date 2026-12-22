//! The one timestamp format: RFC 3339, in UTC.

use time::error::{Format, ParseFromDescription};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::error::Kind;

/// Why a timestamp could not be written or read.
///
/// Not `#[non_exhaustive]`: a unit that wraps it gives every variant a code,
/// so adding a variant is meant to break its match.
#[derive(Debug, thiserror::Error)]
pub enum TimestampError {
    /// The time cannot be written as RFC 3339 (its year in UTC is outside 0
    /// to 9999).
    #[error("cannot write {at} as an RFC 3339 timestamp")]
    Format {
        /// The time that was to be written.
        at: OffsetDateTime,
        /// What the formatter reported.
        #[source]
        source: time::error::Format,
    },
    /// The text is not an RFC 3339 timestamp, or its year in UTC is outside 0
    /// to 9999.
    #[error("{text:?} is not an RFC 3339 timestamp")]
    Parse {
        /// The text that was read.
        text: String,
        /// What the parser reported.
        #[source]
        source: time::error::Parse,
    },
}

impl TimestampError {
    /// How this failure is classified: a time no program should hold is a
    /// bug, and unreadable stored text is corrupt data.
    ///
    /// [`Self::Parse`] is classified as if the text had been stored. A caller
    /// that reads what a user typed classifies it as [`Kind::Usage`] itself.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::Format { .. } => Kind::Internal,
            Self::Parse { .. } => Kind::Corrupt,
        }
    }
}

/// Write `at` as an RFC 3339 timestamp in UTC, such as
/// `2026-11-24T09:30:00Z`.
///
/// A fraction of a second is written with as many digits as it needs, up to
/// nine, and a whole second with none. Stamps therefore differ in length and
/// do not sort as text in time order: compare the times instead.
///
/// # Errors
///
/// [`TimestampError::Format`] when the year in UTC is outside 0 to 9999.
pub fn format_rfc3339(at: OffsetDateTime) -> Result<String, TimestampError> {
    let Some(utc) = at.checked_to_offset(UtcOffset::UTC) else {
        return Err(TimestampError::Format {
            at,
            source: Format::InvalidComponent("year"),
        });
    };
    utc.format(&Rfc3339)
        .map_err(|source| TimestampError::Format { at: utc, source })
}

/// Read an RFC 3339 timestamp, with any offset, as a time in UTC.
///
/// The reader takes more than [`format_rfc3339`] writes:
///
/// - any single byte between the date and the time, and `z` for `Z`;
/// - `-00:00`, read as UTC like `+00:00`;
/// - digits of a second past the ninth, which are ignored;
/// - a leap second (`:60`) that falls at the end of a month in UTC, read as
///   the last nanosecond before it. One anywhere else is refused.
///
/// What it returns, [`format_rfc3339`] can write.
///
/// # Errors
///
/// [`TimestampError::Parse`] when `text` is not a timestamp, or its year in
/// UTC is outside 0 to 9999. The error keeps the whole of `text` and shows it,
/// so do not pass a secret.
pub fn parse_rfc3339(text: &str) -> Result<OffsetDateTime, TimestampError> {
    let refused = |source| TimestampError::Parse {
        text: text.to_owned(),
        source,
    };
    let at = OffsetDateTime::parse(text, &Rfc3339).map_err(refused)?;
    // The reader checks the local date only, and another crate in the build
    // may widen the years `time` holds.
    at.checked_to_offset(UtcOffset::UTC)
        .filter(|utc| (0..=9999).contains(&utc.year()))
        .ok_or_else(|| refused(ParseFromDescription::InvalidComponent("year").into()))
}
