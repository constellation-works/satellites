# Changelog

## Unreleased

### Newly refused

- `rule::expand` and `rule::expand_each` return `Error::NoAncestor` for every
  relative rule, including one whose prefix exists below the working directory and used to expand.
- `bwrap::Rules::expand`, `bwrap::write_grants` and `bwrap::prepare_write_grants` return
  `Error::Relative` for every relative rule—exact, trailing `/**` or wildcard, positive or
  `!`-marked—before reading the filesystem, whatever the working directory holds. Exact and
  trailing `/**` rules used to be resolved or compared against the working directory; wildcard
  rules in `bwrap::Rules::expand` used to return `Error::NoAncestor` through `rule::expand_each`.
- `broker::Server::bind` returns `Error::Limits` for a zero
  `broker::Limits::operation`.

### Added

- `broker::Handler::watcher_failed` is told once, with the peer's pid and the `io::Error`, when a
  worker closes a connection because its cancellation watcher pipe or thread could not be started.
  Its default ignores it. A defaulted trait method follows `Handler::accept_failed` and avoids a
  breaking change to the exhaustive `Closed` enum while preserving the structured `io::Error`.
- The opt-in `test-support` feature adds `broker::Server::wait_idle` to wait with a deadline until
  no connection holds an admitted place.

### Changed

- `seatbelt::Profile::read_boundary` keeps a denied directory closed inside a broader readable
  one. A readable directory deeper inside the denied one is still re-allowed.
- The rule `/**` names the filesystem root in `bwrap::Rules` and in
  `landlock::Boundary::read_exclusions`. `bwrap::Rules` used to read it as an empty path, so
  `/**` gave no writable root. It now makes the root writable, and `!/**` holds it read-only.
- A broker that cannot start a call's cancellation watcher closes the connection without calling
  the handler. The watcher now needs a pipe for each call.
- `broker::Handler::closed` is documented as told of each connection closed without an answer,
  except a watcher that could not start (`Handler::watcher_failed`) and three closes no method is
  told of: a connection whose blocking mode or timeouts could not be set, a connection the queue
  could not take, and a queued connection still waiting when the server stops. Those three were
  never reported, and the docs now say so. No behavior changes.

### Fixed

- When a worker cannot start its cancellation watcher pipe or thread, the broker now reports the
  failure to `Handler::watcher_failed` instead of silently dropping the error and closing the
  connection with no report. `Handler::call` is not run, and a panic inside `watcher_failed` is
  dropped rather than reported as `Closed::HandlerPanicked`.
- `broker::Limits::anchor_wait` and `broker::Limits::request` accept any duration, up to
  `Duration::MAX`. Shorter waits end when they did before.
- A broker reply is sent when the handler returns. It no longer waits for the cancellation
  watcher's 50 ms poll.
- A `Grant::WriteTree` extra grant on a file, carved by a read restriction, compiles to
  `Grant::WriteOnlyFile`.
- A grant carved from an enumerated one stays enumerated. An enumerated read tree that vanishes
  after it was carved is skipped instead of failing.

## 0.2.1

### Added

- `landlock::Compiled::resolved_write_roots` returns the resolved path of each write root
  in input order, including repeats.
- The opt-in `test-support` feature adds `broker::Anchor::for_ancestor` for
  broker tests on Linux and macOS.

## 0.2.0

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
- `bwrap::Plan::rules` takes a deny without a wildcard for a path beneath a regular file, such as
  `!/app/notes.txt/cache`, as one for an absent path. Where no writable mount reaches it the plan
  is accepted and the deny is not listed; where one does it is refused, or listed, with that
  reason. It used to be refused, or listed, everywhere as a path that cannot be inspected. A rule
  that leads to the file through a link or a `..` still is.

### Security

- On macOS 27, cw-sandbox 0.1.0 could reveal a denied file’s size, owner and timestamps,
  but never its contents, and 0.2.0 fixes that metadata leak.
- Each Seatbelt read deny, mask and read boundary names `file-read-metadata` beside `file-read*`, and
  so do the paths a read boundary opens again. On macOS 27 a clause that names one operation wins
  over a general one wherever each stands. A caller's own re-allow after one of these, added with
  `Profile::raw`, has to name both: `(allow file-read* file-read-metadata ...)`.
- `bwrap::Plan::rules` refuses, or lists, a deny for an absent path or with a wildcard also when a
  name on the path's way is looked up in a writable directory, wherever that name leads. An example
  is `!/work/link/cache` where `/work` is writable and `link` leads outside it. It used to accept
  such a deny. A caller that meets this can write the rule with the resolved path.

## 0.1.0

First release: path rules, the descriptor hand-off, Linux Landlock, Linux Bubblewrap, macOS
Seatbelt and a call broker. Landlock rulesets are Linux only, Bubblewrap confines on Linux only,
Seatbelt on macOS only, and the broker answers on Linux and macOS; the README's
[Platforms](README.md#platforms) section says what builds elsewhere. Read
[What it does not promise](README.md#what-it-does-not-promise) before relying on it.
