//! Timestamps written and read at the edges of the supported years, and over
//! seeded draws.
//!
//! A failure prints the seed; set `CW_BASE_SEED` to draw the same values
//! again.

#![expect(
    clippy::disallowed_methods,
    reason = "time fixture: reads the seed from the environment"
)]

use cw_base::time::{Clock, format_rfc3339, parse_rfc3339};
use cw_base::{Kind, TimestampError};
use time::{Date, Duration, OffsetDateTime, UtcOffset};

/// The nanoseconds a draw starts from: none, trailing zeros, one and all.
const FRACTIONS: [u32; 4] = [0, 120_000_000, 1, 999_999_999];

const SEED: u64 = 0x39117;

/// What near-timestamp text is made of.
const PIECES: [&str; 20] = [
    "0",
    "1",
    "2",
    "5",
    "6",
    "9",
    "-",
    "+",
    ":",
    ".",
    "T",
    "t",
    "Z",
    "z",
    " ",
    "\n",
    "\u{0}",
    "é",
    "🦀",
    "2026-01-01T00:00:00",
];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `SplitMix64`.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^= value >> 31;
        value % bound.max(1)
    }

    fn piece(&mut self) -> &'static str {
        let index = usize::try_from(self.below(PIECES.len() as u64)).unwrap_or(0);
        PIECES[index]
    }
}

/// The seed, printed as it is drawn: the harness shows that only for a test
/// that fails.
#[expect(
    clippy::print_stderr,
    reason = "a failed run must say how to draw it again"
)]
fn seed() -> Result<u64, std::num::ParseIntError> {
    let seed = std::env::var("CW_BASE_SEED").map_or(Ok(SEED), |text| text.parse())?;
    eprintln!("CW_BASE_SEED={seed}");
    Ok(seed)
}

/// The first or last second of `year`, at `offset_hours` from UTC.
fn edge(
    year: i32,
    last: bool,
    offset_hours: i8,
) -> Result<OffsetDateTime, time::error::ComponentRange> {
    let (month, day, hour, minute, second) = if last {
        (time::Month::December, 31, 23, 59, 59)
    } else {
        (time::Month::January, 1, 0, 0, 0)
    };
    Ok(Date::from_calendar_date(year, month, day)?
        .with_hms(hour, minute, second)?
        .assume_offset(UtcOffset::from_hms(offset_hours, 0, 0)?))
}

/// Whatever `text` is, reading it returns; what is read can be written, and
/// reads back the same.
fn check_read(text: &str) -> TestResult {
    match parse_rfc3339(text) {
        Ok(at) => {
            assert_eq!(at.offset(), UtcOffset::UTC, "{text:?}");
            assert_eq!(parse_rfc3339(&format_rfc3339(at)?)?, at, "{text:?}");
        }
        Err(error) => assert!(matches!(error, TimestampError::Parse { .. }), "{error:?}"),
    }
    Ok(())
}

#[test]
fn a_written_time_reads_back_as_the_same_instant() -> TestResult {
    let mut draw = Draw(seed()?);
    let first = edge(0, false, 0)?;
    let span = u64::try_from((edge(9999, true, 0)? - first).whole_seconds())?;

    for _ in 0..5000 {
        let fraction = match draw.below(5) {
            4 => u32::try_from(draw.below(1_000_000_000))?,
            class => FRACTIONS[usize::try_from(class)?],
        };
        let at = first
            + Duration::seconds(i64::try_from(draw.below(span + 1))?)
            + Duration::nanoseconds(i64::from(fraction));
        // Any offset whose local time is still inside the years `time` holds.
        let minutes = i32::try_from(draw.below(2 * 1439 + 1))? - 1439;
        let offset = UtcOffset::from_whole_seconds(minutes * 60)?;
        let shifted = at.checked_to_offset(offset).unwrap_or(at);

        let written = format_rfc3339(shifted)?;

        assert!(written.ends_with('Z'), "{written}");
        assert_eq!(parse_rfc3339(&written)?, at, "{written}");
        assert_eq!(Clock::fixed(shifted).now_rfc3339()?, written);
    }
    Ok(())
}

#[test]
fn the_first_and_last_writable_times_are_read_and_written() -> TestResult {
    for (text, at) in [
        ("0000-01-01T00:00:00Z", edge(0, false, 0)?),
        ("9999-12-31T23:59:59Z", edge(9999, true, 0)?),
    ] {
        assert_eq!(parse_rfc3339(text)?, at);
        assert_eq!(format_rfc3339(at)?, text);
    }
    Ok(())
}

#[test]
fn an_offset_that_leaves_the_writable_years_is_an_error() -> TestResult {
    for text in [
        "9999-12-31T23:59:59-01:00",
        "9999-12-31T23:00:00-23:59",
        "0000-01-01T00:00:00+01:00",
        "0000-01-01T00:59:59+01:00",
    ] {
        let read = parse_rfc3339(text);
        let Err(error @ TimestampError::Parse { .. }) = &read else {
            panic!("{text}: {read:?}");
        };
        assert_eq!(error.kind(), Kind::Corrupt);
    }
    // The same offsets one hour further in are read.
    for text in ["0000-01-01T01:00:00+01:00", "9999-12-31T22:59:59-01:00"] {
        check_read(text)?;
        assert!(parse_rfc3339(text).is_ok(), "{text}");
    }
    Ok(())
}

#[test]
fn a_time_outside_the_writable_years_in_utc_is_an_error() -> TestResult {
    for at in [
        edge(-1, true, 0)?,
        edge(-9999, false, 0)?,
        edge(-9999, false, 1)?,
        edge(0, false, 1)?,
        edge(9999, true, -1)?,
    ] {
        let written = format_rfc3339(at);
        let Err(error @ TimestampError::Format { .. }) = &written else {
            panic!("{at}: {written:?}");
        };
        assert_eq!(error.kind(), Kind::Internal);
    }
    Ok(())
}

#[test]
fn a_leap_second_is_read_only_at_the_end_of_a_month() -> TestResult {
    for text in ["2016-12-31T23:59:60Z", "2017-01-01T00:59:60.5+01:00"] {
        assert_eq!(
            format_rfc3339(parse_rfc3339(text)?)?,
            "2016-12-31T23:59:59.999999999Z"
        );
    }
    for text in ["2016-12-30T23:59:60Z", "2016-12-31T22:59:60Z"] {
        assert!(parse_rfc3339(text).is_err(), "{text}");
    }
    Ok(())
}

#[test]
fn the_reader_takes_more_than_the_writer_gives() -> TestResult {
    let written = "2026-01-02T03:04:05.123456789Z";
    for text in [
        "2026-01-02t03:04:05.123456789z",
        "2026-01-02 03:04:05.123456789Z",
        "2026-01-02_03:04:05.123456789Z",
        "2026-01-02T03:04:05.12345678999999999999999999999999999999Z",
        "2026-01-02T03:04:05.123456789-00:00",
        "2026-01-02T03:04:05.123456789+00:00",
    ] {
        assert_eq!(format_rfc3339(parse_rfc3339(text)?)?, written, "{text}");
    }
    Ok(())
}

#[test]
fn stamps_do_not_sort_as_text() -> TestResult {
    let whole = parse_rfc3339("2026-01-01T00:00:00Z")?;
    let later = parse_rfc3339("2026-01-01T00:00:00.5Z")?;
    assert!(whole < later);
    assert!(format_rfc3339(whole)? > format_rfc3339(later)?);
    Ok(())
}

#[test]
fn any_text_is_read_or_refused() -> TestResult {
    let mut draw = Draw(seed()?);
    for text in [
        "",
        "2026",
        "1900-02-29T00:00:00Z",
        "2025-02-29T00:00:00Z",
        "2026-01-01T00:00:00+24:00",
        "2026-01-01T00:00:00+00:60",
        "2026-01-01T00:00:00.Z",
        "2026-01-01é00:00:00Z",
        "+002026-01-01T00:00:00Z",
        "-0001-01-01T00:00:00Z",
        "2026-01-01T00:00:00Z\n",
        "2026-01-01T00:00:00Z\u{0}",
    ] {
        check_read(text)?;
    }
    check_read(&"2".repeat(65_536))?;

    let good = "2026-12-31T23:59:59.5+05:30";
    for cut in 0..good.len() {
        check_read(&good[..cut])?;
    }
    for _ in 0..5000 {
        // Random text, and a timestamp with one place replaced.
        let random: String = (0..draw.below(12)).map(|_| draw.piece()).collect();
        check_read(&random)?;
        let at = usize::try_from(draw.below(good.len() as u64))?;
        check_read(&format!(
            "{}{}{}",
            &good[..at],
            draw.piece(),
            &good[at + 1..]
        ))?;
    }
    Ok(())
}
