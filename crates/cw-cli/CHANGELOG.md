# Changelog

## Unreleased

### Fixed

- A cut table cell is never wider than its column. A cell was measured one character at a time, so
  an emoji with a presentation selector (U+FE0F), among others, came out wider than the terminal
  and moved the columns after it. A cut also no longer splits an emoji built with zero-width
  joiners, leaves a combining mark alone before the `…`, or writes a second `…` after one of the
  text's own.
- When every column with a value is optional, the last one shown stays, and is cut when it alone is
  too wide. All of them could be left out, and each record was a blank line.

### Documentation

- With `--format json`, stderr can hold plain lines beside the error object: notices, warnings and
  log events. Log events are not redacted.
- `wrap` keeps a character and its zero-width marks together, not every full grapheme.
- The README says that colour needs a terminal that reads ANSI codes, how to have clap's own errors
  escaped, and that there is no panic handler.
- `completion::handle` returns `true` also when the script could not be written; `Sink::finish`
  reports that.
