# cw-app

The one path from any surface (a command line, an MCP server) to a program's commands: the
context a command runs in, the environment captured once, and an append-only audit log.
The crate is generic over what the program built at start, including its store, records,
commands and command-specific error codes.

| Item | What it does |
|---|---|
| `App` | What a program supplies once: its state, commands, outcome and error; which commands are audited, how to run one, what an outcome acted on, optionally which record a command is aimed at |
| `exec::<A>(runtime, origin, command)` | Appends a started line before running a mutating command, then returns a `Finished` |
| `AuditMeta::itemized` | A command that writes zero or many records: nothing is written before `run`; it admits its items through `ctx.audit().admit(items)` inside its transaction |
| `Finished` | Render the result, then call `settle()` to append the outcome. An outcome append error comes back as an `AuditWarning` |
| `Runtime<S>` / `Ctx<'_, S>` | What the program built at start, and the borrowed view a command runs against: state, clock, origin |
| `Origin`, `Surface` | The surface (`cli`, `mcp`) and what the client said about itself, recorded as the self-reported actor beside the host's `euid` |
| `Env::capture()` | The only read of the process environment; `Env::from_vars` for tests |
| `EnvVar`, `KIT_VARS`, `env::table(app, own)` | One declaration per variable read; the kit's own list; the Markdown usage table of both |
| `env.app(name).data_dir(explicit)` | Explicit root, else `<APP>_ROOT`, else `$HOME/.<app>`; a pure function of the captured value |
| `AuditLog` | `<root>/audit.jsonl`: append under its own lock, read within a cap |
| `testing::exec_admitting` | A test helper that fails when an itemized command returns `Ok` having written without admitting |

## Terminal confirmation

A surface may call `read_terminal_confirmation(expected)` after showing its prompt.
It reads one newline-terminated line from the process's terminal stdin and compares the
text exactly, within 256 UTF-8 bytes. A mismatch, EOF, excess input or a non-terminal
stream gives a typed error. An overlong line is discarded through its newline before the
error is returned. This is written for Linux and macOS terminals: a Windows console's line
ending is not removed, so the confirmation is refused there. Pass the resulting `TerminalConfirmation` to core, where
`proof.consume(required_text)` consumes it and checks the exact text again. Terminal
confirmation establishes interaction only. Account identity and authorization belong to
the caller.

## The chokepoint

```rust,ignore
let finished = exec::<Notes>(&runtime, &origin, command);
render(finished.result());               // the surface's own output
let (_result, warning) = finished.settle();
if let Some(warning) = warning { eprintln!("warning: {warning}") }
```

- A command whose `App::audit` returns `Some` runs only after the started line is appended
  and synced. If the append fails, `Finished::result` returns `audit_start_failed` with
  the typed `cw_app::Error` cause. An ID generation failure returns `audit_id_failed`.
- After rendering, `settle` appends the outcome with the same ID. Dropping a pending
  outcome still attempts to append it if the command returned.
- A read-only command (`None`) creates no file and takes no lock.
- The app's typed error reaches the caller as `cw_base::Error` with the app's kind and code,
  and the typed cause is recoverable with `downcast_ref`.
- The clock and the actor a command sees come from its `Ctx`; a test pins the clock with
  `Runtime::with_clock(Clock::fixed(..))`.

Production code reaches a command through `exec` only. `Runtime::ctx` and `Ctx::new` are for
tests: their audit handle is detached, and a program can refuse both in its `clippy.toml`.

## Itemized commands

A command declares one of three audits: none (`App::audit` returns `None`, read-only), single
(`AuditMeta::new`, one record) or itemized (`AuditMeta::itemized`, zero or many). One hook
invocation can write one record and refuse another, write several, or change nothing, yet it
is one transaction and one reply. For an itemized command `exec` writes nothing before the run
and never calls `App::subject` or `App::target`:

```rust,ignore
// Inside the command's transaction, after the last write and before the commit:
ctx.audit().admit(items)?;   // Item::wrote(subject) or Item::refused(subject, "code")
// ... commit ...
```

- `admit` gives each item its own 128-bit id and appends all the started lines in one append
  under one hold of the audit lock. An `Err` (`audit_start_failed`, or `audit_id_failed`)
  means nothing may commit: return it and roll back. It leaves no outcome line. A command
  admits once; a second `admit` is `audit_admitted_twice`, and a command that is not itemized
  gets `audit_not_itemized` (both kind `internal`). Admitting no items writes nothing, takes
  no lock and does not count as the one admission, before or after it. A subject is guarded like any target: an identifier of at most 128 bytes, else `<invalid>`.
- The kit keeps the `Batch`; the surface settles it after the reply, as it does `Finished`
  for a single command. If `run` returned `Ok`, each item's outcome is what was admitted
  (success, or failure with its refusal code), in one append. If `run` returned `Err`,
  every item settles as a failure with the command's code, so a rolled-back write never
  has a success line.
- `Batch::committed()` is for a command whose commit is not its last fallible step: it
  fixes the results and writes the outcome lines at once. A later settle adds none, and a
  failed write there is the `AuditWarning` settle returns.
- An itemized command that fails with nothing admitted writes one standalone failure line
  with its code after the reply. One that succeeds with nothing admitted writes no line. After a
  failed `admit` the log is left alone: no outcome and no standalone line.
- `Finished::admitted()` is how many items were admitted. A `Ctx` built with `Ctx::new` has a
  detached handle: `admit` writes nothing and succeeds, so a test can run one command's logic
  without a log.
- The kit cannot see the command's transaction, so nothing forces a call to `admit` before the
  commit. `cw_app::testing::exec_admitting(runtime, origin, command, wrote)` runs the command
  and panics when it is itemized, returned `Ok`, admitted nothing, and `wrote()` says the
  store changed.
- Each item is an ordinary started and outcome pair, and `AuditLog::read`
  pairs them by id. The started lines precede the commit rather than the run; the guarantee
  is the same: no committed write lacks its audit line, and a failed start append refuses
  the write.

## The audit log

- **Identifiers only.** A line holds the time, surface, self-reported actor, host `euid`,
  command name, status, target, `instruction_session`, `instruction_message`, stable error code
  and duration. The self-reported actor is the client's claim, recorded only when it is an
  identifier (at most 64 bytes of ASCII letters, digits and `.` `_` `-` `@` `+` `:` `/`), else
  as `<invalid>`. The target and both instruction IDs use the same rule with a 128-byte limit.
  A missing ID is `null`. Supply resolved IDs only and keep instruction text, argument values
  and error messages out of the log.
  Before writing, whole values beginning with case-sensitive `ghp_`, `gho_`, `ghu_`, `ghs_`,
  `ghr_`, `github_pat_`, `sk_live_`, `rk_live_`, `sk-proj-` or `sk-` and followed by at least
  20 ASCII letters, digits, `_` or `-` through the end become `<invalid>`. The longest matching
  prefix wins. This detects only these shapes: shorter fragments, other credentials, embedded
  prefixes and case variants can remain visible. Existing history is unchanged.
  The test-checked write inventory is `credential_shapes_are_guarded_on_direct_appends` (direct),
  `credential_shapes_are_guarded_on_command_and_item_writes` (command and itemized writes,
  including instruction IDs), in `tests/audit.rs` and `tests/instruction.rs` respectively.
- **Host identity.** Each line records `euid`, the effective user ID of the process that
  wrote it, stamped at write time: a value a caller passes in is replaced. It sits beside
  `self_reported_actor`, which is a claim and never identity. `euid` names the account the
  process runs as, so clients that run as one user share it; it says which account wrote a
  line, not which client did. On Windows there is no user ID here, and `euid` is `null` on
  every line: a recorded gap, so a Windows line has no host-derived identity.
- **The target is known before the command runs.** An app may implement `App::subject`: the
  id of the record a mutating command is aimed at, resolved against its own state (a read,
  before the started line; `None` by default). The started line carries it as the target and
  the outcome line keeps it on failure, so a refused write and a start with no outcome
  still name their record. On success `App::target(outcome)` wins when it names a record
  (a newly created id); otherwise the subject stays. Return a resolved id, never the selector
  the user typed.
- **The instruction is known during the run.** A single-record command calls
  `ctx.audit().instruction_session(id)` once it resolves the session and
  `ctx.audit().instruction_message(id)` once it finds the message. The notes go on the
  outcome line on success or refusal. Its started line has neither ID. Read-only and
  detached contexts ignore notes. An item supplies the IDs via
  `Item::on_instruction(session, message)`, and both of its lines carry them.
- **Its own lock.** Appends go through `cw_fs::append` under `<root>/.audit.lock`, never a
  program's own lock, so a command that timed out on that lock still records its failure.
- **Write-ahead.** A started append failure stops the command. An outcome append failure
  returns a warning and preserves the command's result. The reader pairs lines by ID and
  returns one record per command in start order. A start with no outcome has `Status::Unknown`
  and no duration. A completed record reports its duration in `Record::duration_ms` as `Some`.
- **Versioned.** Format 6 adds `instruction_session` and `instruction_message`. Format 5
  names the claim `self_reported_actor` (format 4 wrote it as `actor`) and adds `euid`.
  Format 4 adds `phase`, with `started` and `outcome` lines sharing an `id`.
  Formats 1 through 5 upgrade through their declared steps. Direct `AuditLog::append` calls
  are written in the newest format. A newer line is refused in its place while other lines
  are read. A torn last line is left out by the reader and closed with a line break by the
  next append. An append reads the last 128 KiB under the lock and refuses a log whose newest
  readable format is newer than this build or cannot be found in a tail cut from a longer log.
- **Existing logs.** Lines in formats 1 through 5 read with both instruction IDs absent.
  In formats 1 through 4, `actor` reads as `self_reported_actor` and `euid` reads as `None`.
  New lines are appended to the same file in format 6. A build that writes format 5 refuses
  to append once the log's newest readable line is format 6 and reads a format 6 line as
  `NewerFormat`. Code that used `Record::actor` now uses `Record::self_reported_actor`.

### What the log does and does not hold

- **Guarded fields.** The self-reported actor, the target and the two instruction IDs are
  checked as described above. The time, surface, command and error code are written as given,
  by `AuditLog::append` too. JSON escapes every line break, so no text can start a new line.
- **Line length.** A line longer than 64 KiB, its line break included, is refused with
  `Error::Encode`.
- **Pairs.** An outcome without a target keeps the target of its started line. An outcome with
  another command than its start, or with status unknown, is a `Corrupt` line and the start
  stays `Status::Unknown`.
- **Torn lines.** A last line that lost only its line break is complete, so it is read once the
  next append closes it. Anything shorter is then reported as one `Corrupt` line. The 128 KiB an
  append reads holds a torn line of the maximum length after a whole one of the maximum length,
  so one torn line does not stop later appends. A second tear, before any whole line follows a
  long torn one, can fill it; the next append is then refused with `Error::UnknownLog`.
- **Failed appends.** When the append of the started lines fails partway, or its sync fails,
  whole started lines can remain and read as `Status::Unknown`. The command still does not
  commit. This holds for a single command and for an itemized one.
- **Growth.** The file only grows, and a read of a file past its cap is refused.
- **Not tamper-evident.** Whoever can write the file can rewrite, remove or reorder its lines.
- **Errors name the path.** An error from the log carries its path, which can come from
  `<APP>_ROOT` or `HOME`.

Read the log back using only `cw_app` paths, including its byte cap:

```rust,ignore
use cw_app::{AuditLog, Cap};

let log = AuditLog::new(root);
for record in log.read(Cap::bytes(1 << 20))? {
    let record = record?;
    println!("{} {:?}", record.command, record.status);
}
```

## The environment

`Env::capture()` is called once, in `main`. The presentation variables live in the same
snapshot: `NO_COLOR`, `CLICOLOR_FORCE`, `TERM`, `COLUMNS`, `<APP>_FORMAT`, `<APP>_LOG`. An empty
value reads as unset. Names are matched exactly, on Windows too.
`Debug` shows variable names only, never values. `clippy.toml` bans the `std::env` reads, and
`src/env/` is the one module whose `#![expect]` allows them, so `make ci-lint` fails when another
file under `src/` reads the environment. Tests and examples may read it under their own reasoned
expectations.

## Declaring variables

Every variable a program reads is declared once, as a `const` `EnvVar`: its name (global, or
a suffix under the program's prefix), what it means, its default and the flag it stands in
for. The kit declares its own (`KIT_VARS`: the root, format and log variables, `NO_COLOR`,
`CLICOLOR_FORCE`, `TERM`, `COLUMNS`, `HOME`, `USER`, `USERNAME`) and reads them only through
those declarations; a program declares its own the same way and reads one with
`env.app(name).get(&VAR)`.

```rust,ignore
const STEP: EnvVar = EnvVar::app("STEP", "How much `add` adds.").with_default("`1`").with_flag("--step");
let step = env.app("tally").get(&STEP);           // TALLY_STEP
let usage = cw_app::env::table("tally", &[STEP]); // the kit's rows, then the program's
```

`table(app, own)` renders one Markdown table (variable, meaning, default, flag), the kit's
variables first and then the program's, in the order given, each on one row (a line break in
the text is written as `<br>`, a `|` escaped). It depends only on its
arguments, so a program's golden test pins its usage document to it: generate the section
from `table`, and a variable added, renamed or reworded without updating the document fails
the test.

## Errors

`cw_app::Error` has `kind() -> cw_base::Kind` and no code: the program that wraps it names its
own. The enum is not `#[non_exhaustive]`, so a new variant breaks a match that names them all; its
variants with named fields are, so match those with `..`.

## Example

```sh
cargo run -p cw-app --example command_pair
cargo run -p cw-app --example itemized
```

In a project of your own, add what the two use and copy the files to `examples/`:

```sh
cargo add cw-app cw-base cw-fs tempfile thiserror
```

## Moving from 0.1

The variants of `Error` with named fields may gain a field in a compatible release, so they are
`#[non_exhaustive]` now.

- **You name the fields in a pattern.** Add `..`. The compiler points at each place.
- **You build one yourself.** That no longer compiles. Give your own error a variant for a failure
  that your program found.
- **A test builds a rare one** to check the code your program gives it. It cannot any more. Bring
  the situation about with a real file, or move your code table into a function that the compiler
  checks for completeness, and test the cases you can reach.

## License

MIT.

## Audit directory

Reads and appends require a private data directory without parent traversal
or a symbolic link at the final component. Reads leave missing paths alone.
On Unix, root or the effective user must own each ancestor. Shared writable
ancestors must be sticky. Only root-owned ancestor links are accepted, with
their targets checked too. Native Windows callers must protect the path with
access controls. The lock and log share one absolute root for each append.
