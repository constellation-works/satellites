# cw-cli

What every command line repeats: one terminal decision, a sink whose stdout carries only the
payload, error rendering with the exit code from its kind, logging to stderr, and grouped
root help. Mechanism only: it is parameterised by the program's name, names no command,
record or error code of its own except the shared `completions` subcommand, and reads no
environment variable itself; the program passes the snapshot `cw_app::Env::capture()` took.

| Item | What it does |
|---|---|
| `Terminal::detect(&env, app, format)` | The one decision, made once: colour for stdout and stderr, the width a table fits, the output mode |
| `Terminal::decide(&env, app, probe, format)` | The same decision as a pure function of the snapshot and a `Probe` of the streams, for tests |
| `Format` | `auto`, `table` or `json`: a `clap::ValueEnum` for the program's `--format` flag |
| `Probe::can_ask()` | Whether a question on stderr reaches a person who can answer on stdin |
| `Sink::stdio(terminal)` / `Sink::new(terminal, out, err)` | The only path to stdout and stderr |
| `sink.pretty_json()` | Opt-in: writes the JSON form indented, as `serde_json::to_string_pretty` does. Compact is the default |
| `sink.emit(&payload, to_table)` | One payload, rendered as a borderless table, tab-separated lines or one JSON document |
| `sink.emit_text(&payload, to_text)` | The same for a detail view that is not a list; escapes except line breaks and tabs |
| `sink.emit_text_spans(&payload, to_spans)` | A detail view composed of `TextSpan`s, optionally coloured by `Role` |
| `Column::new(h).right().truncatable().optional(order)` | A table column: right-aligned, cut to fit, left out to fit in ascending `order` |
| `table.render(width, color)` | Render one table to a string so several fitted tables can form one human view |
| `wrap(text, width, indent)` | Text wrapped to the terminal's width for a detail view, later lines indented |
| `sink.notice(text)` / `sink.warn(text)` | One escaped line on stderr, in every mode |
| `sink.notice_lines(lines)` / `sink.warn_lines(lines)` | One escaped line per entry on stderr, the only multi-line stderr |
| `sink.finish()` | Flush stdout once the command is done; a closed reader is success |
| `sink.report(&error, hint)` | A `cw_base::Error` on stderr, and the `Exit` its kind calls for |
| `exit_code(kind)` | 2 for `Kind::Usage`, 1 for every other kind |
| `Logging::from_env(&env, app).init()` | `tracing` to stderr at the level `<APP>_LOG` names, `warn` by default |
| `help::grouped(cmd, groups, width)` | The root help with commands under headings, one-line summaries |
| `help::summary_faults(&cmd, SUMMARY_LIMIT)` | The check a program's test calls: the first `about` line of each subcommand, at every depth, is not blank and is at most 70 characters; the root and subcommands named `help` are not checked, but what is under `help` is |
| `help::option_faults(page)` | What is wrong with a printed page's options and arguments: over 100 columns, text on the next line, a default or the values twice |
| `help::group_faults(&cmd, page)` | What is wrong with its lists of commands: flat up to seven, under headings above |
| `help::setup_faults(page, tool, own)` | What is wrong with the setup commands every program shares: their order and words |

## The terminal decision

Made once, in `src/terminal/`, from the captured environment and `isatty`; no other file
asks, and `scripts/check-dependency-direction.sh` fails when one does.

- **Colour** is off when the stream is not a terminal, when `TERM=dumb`, and when
  `NO_COLOR` is non-empty. A non-empty `CLICOLOR_FORCE` turns it on for a terminal, a dumb
  one included, but never over `NO_COLOR` and never for a pipe. stdout and stderr are
  decided apart, so `tool | less` still colours an error on the terminal. Colour needs a
  terminal that reads ANSI codes: the crate does not switch a Windows console to them.
- **Width** is known only when stdout is a terminal: `COLUMNS`, else the terminal's own size
  (Unix). With no width a table is never cut.
- **Mode**: the flag, then `<APP>_FORMAT`, then `auto`. `auto` is a table on a terminal and
  tab-separated lines otherwise. An unrecognised variable value falls back to `auto`.

## Output

- stdout carries the payload and nothing else; notices, warnings and errors go to stderr in
  every mode.
- A table is borderless: one header row, exactly one line per record, two-space gutters,
  numbers right-aligned (`Column::right`), `-` for an absent cell. Widths are measured in
  display columns, so a wide character counts two. Only a column marked `truncatable` is
  cut, only on a terminal, and a cut value ends in a single `…`. A cut measures the text it
  keeps as a whole and never falls between a character and the zero-width characters after
  it, or inside an emoji built with zero-width joiners.
- **Fitting a table to a terminal.** With a known width (stdout is a terminal), in order:
  1. Columns with no value in any row are left out first, header included, with no
     notice; when every column has no value, the first column stays so each record still
     has a line. A cell has no value when it is `Cell::absent()` or empty text (a
     continuation row's layout cells); `Cell::new("-")` has one.
  2. The truncatable columns that must shrink share one cap: the largest width at which
     the line fits, each column raised to its floor (eight columns, or its header's width
     when wider) and never widened past its own text. A column narrower than the cap is
     whole. A table with one truncatable column fits as it always did.
  3. While that cap is below the readable width of 20 columns and cuts some column, or the
     line cannot fit at all, optional columns (`Column::optional(order)`) are left out in
     ascending `order` whatever their position, two of the same order rightmost first
     (including the first original column when marked optional). The last column shown
     always stays, optional or not. Mark only a column the program shows elsewhere, in a
     detail command or the JSON.
  4. While the line still cannot fit, remaining columns are left out from the right. The
     first remaining column stays; it is cut with `…` only when it alone is wider than
     the terminal.

  No line is ever wider than the terminal. On this fitted-table path only, the columns
  left out in steps 3 and 4 are named in one stderr notice, in table order:
  `left out to fit the terminal: TOPICS, ROUTE` — but only while stdout is still open
  after the table is written. If the latch was already shut, or that write shuts it, no
  notice is written. With no width (a table piped with `--format table`) every column is
  shown, nothing is cut and nothing is named; tab-separated and JSON output are not
  fitted, keep every field and never carry this notice.
- **Composing tables.** A multi-section detail view can render each table with the same
  terminal decision, then join the strings. Pass `terminal.width()` and
  `Color::of(terminal.color())` to `Table::render`; it applies the same display-width fitting,
  escaping, alignment and optional-column rules as the sink. Direct rendering returns only
  the table text and does not write the sink's notice for columns left out to fit.
- **Wrapping text.** `wrap(text, width, indent)` wraps text for a detail view: every line
  has `width - indent` display columns for text, the first included (the caller has already
  written `indent` columns there, a label for instance), and each later line starts with
  `indent` spaces. It breaks at spaces and tabs (the whitespace at a break is dropped; a
  tab kept inside a line is written as a space), keeps the text's own line breaks, and
  breaks a word only when it alone is wider than the line. Width is measured on the escaped
  form the sink writes; the text comes back unescaped for `emit_text` or `emit_text_spans`
  to escape. A character and the zero-width characters after it (an emoji presentation
  selector such as U+FE0F, a combining mark, a zero-width joiner and the character it
  joins) are measured as one unit, so a heart plus U+FE0F is two columns, and a unit is
  never split or dropped, also when a long word is broken. Room is at least eight columns,
  so a unit always fits a line; one wider than the room would be written whole on a line
  of its own. A unit is not a full grapheme: a break inside a long word can separate a
  skin tone, the two halves of a flag or a few scripts' ligatures, and no line gets wider
  by it. With no width, or under eight columns of room, the text comes back unchanged.

  ```rust,ignore
  let label = "Summary: ";
  let body = wrap(&note.summary, sink.terminal().width(), label.width());
  sink.emit_text(&note, |_| format!("{label}{body}"))?;
  ```
- A list with no records writes nothing to stdout in a table or piped (no lone header) and
  `[]` in JSON; the line on stderr naming what was searched is the program's.
- Piped, the same rows are tab-separated lines with no header.
- Every control character in a value is written as a visible escape (`\n`, `\t`, `\r`,
  else `\u{...}`), so a value cannot break its line or reach the terminal as control.
  The line and paragraph separators (U+2028, U+2029) and the bidirectional formatting
  characters (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069) are escaped the same
  way: they are not controls, but a separator can show as a line break and a bidirectional
  mark reorders the text after it, so a value would read as something it is not. Other
  invisible characters, such as a zero-width joiner, are left alone.
  JSON writes backspace, tab, line feed, form feed and carriage return as `\b`, `\t`, `\n`,
  `\f` and `\r`; every other control in U+0000–U+001F, DEL and the C1 controls
  (U+007F–U+009F), and the separators and bidirectional characters above, as `\uXXXX`.
  The document is the same text on any reader, and a value cannot reach a terminal as
  control.
- JSON is compact by default: one line, then a line break. `sink.pretty_json()` opts in to
  the same document indented as `serde_json::to_string_pretty` writes it, with one line
  break after it. It applies to `emit`, `emit_text` and `emit_text_spans` alike, changes
  nothing in table or plain output, and writes through the same latch, so a closed stdout
  and every other write failure behave as above.
- `notice` and `warn` write text in every mode, and `report` writes text in human mode.
  Those three escape the same characters in their text the same way (`\n`, `\t`, `\r`,
  else `\u{...}`): a line feed, carriage return, tab or ESC in the argument comes out
  escaped, never as control, so a value cannot forge a second `error:` or `warning:`
  line. Several stderr lines need `notice_lines`/`warn_lines`, one escaped line per
  entry; passing raw text with a line feed never writes two lines.
  In JSON mode `report` writes its envelope as JSON and uses the JSON spellings above
  instead: `\b`, `\t`, `\n`, `\f` and `\r`, and `\uXXXX` for the rest. So a line
  separator reads `\u2028` in the JSON envelope where the human form reads `\u{2028}`.
  The JSON is round-trippable: read it with a parser and it parses back to the same
  text. The human escapes are display-only and do not round-trip: a backslash in the
  value is left as written, so a real U+2028 and the literal text `\u{2028}` produce
  the same human bytes and a reader cannot tell which the value held. To recover the
  text, read the JSON with a parser rather than matching the human spelling.
  `emit_text` instead keeps line breaks and tabs for the detail view and escapes the
  rest.
- `emit_text_spans` applies the same escaping to each span before painting its role;
  JSON mode serializes the payload without calling the span builder. For example:

  ```rust,ignore
  sink.emit_text_spans(&note, |note| vec![
      TextSpan::new("Priority: "),
      TextSpan::new(&note.priority).role(Role::Warn),
  ])?;
  ```
- Colour is one of six roles (`Role`): ok, warn, error, active, muted, neutral, each a basic
  16-colour code. The program maps its values onto roles in one table of its own.
- **A closed stdout** (`tool list | head -1`) latches the sink shut: later writes do
  nothing, the command runs to its end (its commit included), and `finish` reports success,
  so the process exits 0 with nothing on stderr — and, once latched, no fitted table emits
  the left-out-columns notice either. Any other write failure comes back from
  `finish` as `Error::Output`, once the command is done.

## Errors

```rust,ignore
let outcome = run(&mut sink).and_then(|()| sink.finish().map_err(MyError::from));
let exit = match outcome {
    Ok(()) => Exit::SUCCESS,
    Err(error) => sink.report(&cw_base::Error::from(error), hint),
};
ExitCode::from(exit)
```

- Text: the first line is `error: <message>`, the message being the error's sentence and
  each cause after it; a known fix follows on a `hint:` line.
- JSON mode: one object on one line, `{"error": ..., "code": ..., "hint": ...}`, where
  `hint` is `null` when there is none and `code` is the program's own stable code.
  The object has a line of its own, but stderr can hold other, plain lines too, in JSON
  mode as well: notices, warnings and log events. Read the line that parses, not the whole
  stream.
- The exit code is 2 for `Kind::Usage` and 1 for every other kind, in one exhaustive match.
- The crate's own `Error` has a `kind()` and no code: the program wraps it and names one. A new
  variant breaks a match that names them all.
- An error clap prints itself does not pass the sink, so what it repeats of the command line
  is not escaped. To have it escaped, render it and give its lines to `notice_lines`, as the
  example does.

## Logging

Each event occupies one line. Messages, fields, span context and startup warnings
show control characters, line and paragraph separators and bidirectional formatting
characters as visible escapes. Other Unicode text is preserved.

Events are plain lines in every output mode, `--format json` included. Nothing in them is
redacted: put no secret in a message, a field or a span. A filter such as `debug` or
`trace` applies to every crate in the program, so it shows the events of its dependencies
too; name the program's own (`notes=debug`) to leave them out.

`Logging::from_env(&env, app)` reads `<APP>_LOG` from the snapshot as a `tracing` filter
(`info`, `notes=debug`). Unset, empty, or commas alone (`,`) means `warn`. A value that does not parse never
fails the command: the level stays `warn` and `warning()` says why; `init()` prints that
warning and installs the subscriber on stderr. That warning is the one line the crate
writes to stderr directly rather than through tracing or a `Sink`: no subscriber exists yet
to carry it, and the sink is built later, from flags parsed after logging starts.
`subscriber(writer)` builds the same subscriber on another writer, for a test.

## Help

`help::grouped` keeps clap's usage, options and footer and replaces its flat command list
with the program's groups. With a terminal width, each summary starts in an aligned summary
column and wraps at word boundaries. If a word is wider than the space available in that
column, the whole summary starts on the next line under its command name. Words wider than
the available space on that fallback line stay whole and may extend past the terminal width.
With no terminal width, each summary stays on one line. Build clap without its `color` and
`wrap_help` features: both make clap ask the terminal on its own. `help::summary_faults` walks the
subcommands at every depth and returns a line for each whose summary (the first line of its
`about`) is blank (empty or only whitespace) or longer than the limit in characters. It
does not check the root command, and it skips a subcommand named `help`, whoever declared
it, but still checks the subcommands under it. A program's own test calls it on its
assembled parser and asserts an empty list.

`help::option_faults`, `help::group_faults` and `help::setup_faults` take a page as the built
program prints it to a pipe and return the faults as text, so a test asserts an empty list
for every page. They cannot judge the words: each line should say by itself what the option
does, before its values.

Left out: NDJSON streaming, log files and rotation, a pager, and a panic handler: a panic
prints Rust's own message, neither escaped nor JSON, and exits 101.

## Example

`cargo run -p cw-cli --example note -- list` runs a two-command program on the crate; the
example's header lists more to try.

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-app cw-base cw-cli thiserror
cargo add clap --no-default-features --features std,help,usage,error-context,suggestions,string
cargo add serde --features derive
```

## Moving from 0.1

`Probe` may gain a field in a compatible release, so it is `#[non_exhaustive]` now, and it says
whether stdin is a terminal.

- **A test builds a `Probe` by hand.** Start from `Probe::terminal(columns)` or `Probe::piped()` and
  set the field that differs.
- **Your program asks the system whether it may put a question.** `Probe::detect().can_ask()` is that
  test: stdin and stderr are both terminals.

The check of the summaries belongs in a test and no command can meet its failure, so it left
`Error`.

- **You match every case of `Error`.** Delete the arm for `Summaries`. A code you gave it was never
  shown to a user and can go too.
- **Your test calls `help::check_summaries(&cmd, limit)?`.** Write
  `assert_eq!(help::summary_faults(&cmd, limit), Vec::<String>::new())`. The lines are the same.

## Shell completions

Mount the shared subcommand on the root clap command and handle it immediately
following parsing. Pass the same command tree, including global arguments, and
finish the sink as for other output:

```rust,ignore
let command = app_command().subcommand(cw_cli::completion::command());
let matches = command.clone().get_matches();
if cw_cli::completion::handle(&matches, &command, &mut sink) {
    sink.finish()?;
    return Ok(());
}
```

A program that installs the script itself gets it as text from
`cw_cli::completion::script("zsh", &command)`.

`completions bash`, `completions zsh` and `completions fish` print static shell
scripts to stdout regardless of the output format. Hidden commands and options
are omitted; visible aliases, flags, global options and possible values come
from the mounted command tree. Invalid shell names are clap usage errors.
