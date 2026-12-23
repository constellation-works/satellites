# Changelog

## Unreleased

### Breaking

[Moving from 0.1](README.md#moving-from-01) says what to edit.

- `broker::exchange` returns a `Response` with the `body` and `request_sent`, whether the whole
  request was written.
- `broker::Timing` and `broker::Limits` are `#[non_exhaustive]`. `Timing::new`, `Timing::deadline`
  and `Timing::connect` build the one; the other starts from `Limits::default()`.
- `broker::ExchangeError::ResponseTooLarge` has a second field, `request_sent`.

### Added

- `broker::Timing::connect` bounds the connect alone, counted from the start of the exchange. A
  connect to a server whose queue stays full then ends at that limit and not at the deadline.
- `broker::ExchangeError::request_sent` says whether the whole request was written, and
  `ExchangeError::timed_out` whether a time limit ended the exchange.
- `broker::Handler::accept_failed` is told when the server cannot take a waiting connection, once
  per run of failures. Its default ignores it.

### Changed

- A server that cannot take a waiting connection, for instance because its process has no
  descriptor left, pauses 50 ms between tries. On Linux it used to try again at once for as long
  as that lasted.
- A request whose last bytes are written as the exchange's deadline passes counts as sent. The
  exchange still ends there, now as `ExchangeError::Read` and not as `ExchangeError::Send`.
- `landlock::Boundary::grants` accepts a wildcard read exclusion whose directory would lie beneath
  a regular file, such as `/app/notes.txt/cache/*.env`. Nothing can exist there, so the rule matches
  nothing, as it already did for a directory that does not exist. It used to return
  `Error::Unresolved` and refuse the boundary. A directory that cannot be resolved for another
  reason, such as a link loop, is still refused.

## 0.1.0

First release: path rules, the descriptor hand-off, Linux Landlock, Linux Bubblewrap, macOS
Seatbelt and a call broker. Landlock rulesets are Linux only, Bubblewrap confines on Linux only,
Seatbelt on macOS only, and the broker answers on Linux and macOS; the README's
[Platforms](README.md#platforms) section says what builds elsewhere. Read
[What it does not promise](README.md#what-it-does-not-promise) before relying on it.
