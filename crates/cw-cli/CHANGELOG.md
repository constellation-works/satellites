# Changelog

## 0.2.0

### Breaking

[Moving from 0.1](README.md#moving-from-01) says what to edit.

- `help::check_summaries` is `help::summary_faults`, and returns the faults as a list, which is empty
  when all is well, as the other checks of a help page do. `Error::Summaries` is gone with it: no
  command could meet it.
- `Probe` is `#[non_exhaustive]` and gains `stdin`. Build one from `Probe::terminal` or
  `Probe::piped` and set its fields.

### Added

- `Probe::can_ask`: whether a question on stderr reaches a person who can answer on stdin.

### Changed

- Raised minimum version: `cw-app` 0.2.0.

## 0.1.3

### Added

- `help::option_faults`, `help::group_faults` and `help::setup_faults` check a help page as the
  program prints it, with the limits `help::OPTION_WIDTH` and `help::GROUP_LIMIT`.
- `completion::script` returns a shell's completion script as text.

### Changed

- Raised minimum version: `cw-app` 0.1.2.

## 0.1.2

### Changed

- Table cells, detail views, notices, warnings, error lines and log lines show the line and
  paragraph separators (U+2028, U+2029) and the bidirectional formatting characters as `\u{...}`
  escapes, as they do control characters. JSON output writes them as `\uXXXX`, which reads back
  the same. Cut columns and wrapped lines measure the escaped text.
- Raised minimum versions: `cw-app` and `cw-base` 0.1.1, `rustix` 1.1.6, `serde_json` 1.0.157.

### Fixed

- The shared `completions` subcommand keeps the program's version and long version.
- A cut table cell is never wider than its column. A cell was measured one character at a time, so
  an emoji with a presentation selector (U+FE0F), among others, came out wider than the terminal
  and moved the columns after it. A cut also no longer splits an emoji built with zero-width
  joiners, leaves a combining mark alone before the `…`, or writes a second `…` after one of the
  text's own.
- When every column with a value is optional, the last one shown stays, and is cut when it alone is
  too wide. All of them could be left out, and each record was a blank line.

### Documentation

- How errors are escaped in the text and in the JSON form, which of the two reads back, and
  what `completions` is an exception to.
- With `--format json`, stderr can hold plain lines beside the error object: notices, warnings and
  log events. Log events are not redacted.
- `wrap` keeps a character and its zero-width marks together, not every full grapheme.
- The README says that colour needs a terminal that reads ANSI codes, how to have clap's own errors
  escaped, and that there is no panic handler.
- `completion::handle` returns `true` also when the script could not be written; `Sink::finish`
  reports that.
