# Changelog

## 0.1.1

### Changed

- `time::format_rfc3339` returns `TimestampError::Format`, and `time::parse_rfc3339` returns
  `TimestampError::Parse`, where converting to UTC leaves the years the `time` crate holds. Both
  panicked before. Handle the error as any other from these calls.
- `time::parse_rfc3339` refuses a time whose year in UTC is outside 0 to 9999, so what it returns
  can always be written again. It could return a year -1 time before. A caller that reads such
  text now gets `TimestampError::Parse` and has to correct or reject it.
- The README and rustdoc state the limits of the timestamp format, the reader, the clock and the
  error type, including when `Clock::fixed` panics.
