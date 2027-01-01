# Changelog

## Unreleased

### Changed

- An append reads the log's last 128 KiB, up from 64 KiB, and `Error::UnknownLog` reports that
  size in `tail`. Its message says no whole line with a readable format was found. The line limit
  stays 64 KiB.

### Fixed

- A torn line close to 64 KiB no longer makes every later append fail with `Error::UnknownLog`.

### Documentation

- The examples refuse a tally they cannot parse, and check their input before the commit point.
- The `command_pair` example refuses an addition that passes the largest tally, keeps the tally
  and audits the failure, instead of saturating and reporting success.

## 0.2.0

### Breaking

[Moving from 0.1](README.md#moving-from-01) says what to edit.

- The variants of `Error` with named fields are `#[non_exhaustive]`, so that a later compatible
  release can add a field. Match the fields with `..`. A program can no longer build one. A test
  can no longer build a rare variant to check the code a program gives it; it brings the situation
  about instead, or leaves the completeness of the match to the compiler.

## 0.1.2

### Added

- `App::target` has a default, `None`. An implementation that only returned `None` can go.

### Changed

- The `Debug` output of `Origin` shows the actor as the audit line records it, and that of
  `Pending`, `Finished`, `AuditHandle` and `Batch` names only the command of the audit record.

### Documentation

- The examples work under any umask, and the README says what they need in a project of your own.
- `Runtime`, `Ctx`, `Finished` and `Pending` say what their `Debug` output holds.

## 0.1.1

### Changed

- Raised minimum versions: `cw-base` and `cw-fs` 0.1.1, `rustix` 1.1.6, `serde_json` 1.0.157.
- `AuditLog::read` keeps the started line's target when the outcome names none. An outcome whose
  command differs from its start's, or whose status is unknown, is an `Error::Corrupt` line and
  the start stays `Status::Unknown`.
- A line in format 4 or older reads with no `euid`, and its claim from `actor`, whatever else
  the line held.
- An append of a line longer than 64 KiB, its line break included, is refused with
  `Error::Encode`.
- Terminal confirmation repeats a read that a signal interrupted while it discards an overlong
  line.
- Documentation: which fields are guarded, torn and partly written lines, growth and tampering,
  error paths, exact variable names, empty admissions and test-only contexts.
