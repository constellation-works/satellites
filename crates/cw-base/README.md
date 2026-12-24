# cw-base

The base every unit of a Rust command-line program builds on: one error type that keeps a
unit's typed error whole, and a clock a test can pin. No I/O and no environment.

## Error and Kind

Each unit keeps its own typed `thiserror` enum and writes one `From` impl beside it that
states the failure's `Kind` and its stable code. Everything above the unit carries
`cw_base::Error`:

- `kind()` says what the caller can do about the failure: `Usage`, `NotFound`, `Refused`,
  `Busy`, `Corrupt`, `Incompatible`, `Config`, `Io` or `Internal`. A command line exits 2
  for `Usage` and 1 for the rest; a tool server marks `Busy` retryable.
- `code()` is the project's own stable `snake_case` code. Kit crates have kinds and no
  codes: the project that wraps their errors names them.
- `downcast_ref::<T>()` gives the typed error back, whole, to a caller that knows the unit.
  It does not look through sources, so forward an `Error` you receive instead of wrapping it
  in another.
- `Display` and `source()` are the typed error's own. Nothing is redacted or escaped, here or
  in `Debug`: keep secrets out of an error, and escape what goes to a terminal.
- A code is not checked. Changing the `Kind` or the code a failure has changes what callers
  do without breaking their build, so treat it as a breaking change.

`Kind` is not `#[non_exhaustive]`: a new kind is meant to break every match that decides
on it.

```rust
use cw_base::{Error, Kind};

#[derive(Debug, thiserror::Error)]
enum StoreError {
    #[error("no note named {0}")]
    Missing(String),
}

impl From<StoreError> for Error {
    fn from(error: StoreError) -> Self {
        match &error {
            StoreError::Missing(_) => Error::new(Kind::NotFound, "note_not_found", error),
        }
    }
}
```

## Time

`Clock::system()` reads the operating system's clock; `Clock::fixed(at)` always answers
`at`, so a test that hands it down pins every stamp. Timestamps are RFC 3339 in UTC:
`format_rfc3339` and `parse_rfc3339`, over the years 0 to 9999.

- A pinned clock never advances. The system clock is wall-clock time and can go backwards;
  there is no monotonic clock here.
- A fraction of a second has as many digits as it needs, up to nine, and a whole second none.
  Stamps do not sort as text in time order: compare the times.
- The reader takes more than the writer gives: any single byte between date and time, `z`,
  `-00:00` (read as UTC), and digits past the ninth (ignored). A leap second is read only at
  the end of a month in UTC, as the last nanosecond before it, so it is not written back as
  it was.
- A time that cannot be read keeps the whole input in its error and shows it: do not pass a
  secret. Its `kind()` is `Corrupt`, for stored text; classify what a user typed as `Usage`
  yourself.
- `OffsetDateTime` and the `time` crate's error types are part of this crate's public API and
  are not re-exported: depend on a matching `time`. A breaking release of `time` is a
  breaking release of this crate.

## What it leaves to others

Deliberate limits, not gaps to be filled:

- `thiserror` defines the typed errors. This crate has no derive for the `From` impl that
  wraps one: each unit writes it, so every kind and code is in view.
- `snafu`'s context selectors and backtraces, and `error-stack`'s attachments and reports of
  several errors, are not here. One `Error` holds one typed error, one kind and one code.
- `time` does calendar arithmetic and other formats: use it directly.
- `jiff` has time zones and civil time. This crate keeps UTC and one format.

## Example

```sh
cargo run -p cw-base --example unit_error
```

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-base thiserror
```

## License

MIT.
