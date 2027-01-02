# Architecture

The layer model that `scripts/check-dependency-direction.sh` enforces
(STD-02 R1, R6). A lower layer never imports a higher one. Adding a crate or
an edge changes this file and that script in the same change. Every crate
and top-level module has its place here, and every path written in code
formatting exists (`scripts/check-architecture-map.sh`, STD-02 R43).

The crates in this workspace are foundation and mechanism kit (STD-02 R4,
R5): reusable file, process, database, test and surface helpers that any
command-line program can use. They are not a layered product, so the
product layering rules bind on restructure rather than on this tree; the
standing note at the end records that.

## `cw-base` — shared error and clock

Owns the one error type every unit meets in plus a test-pinnable clock.
May import no other kit crate.

```
error/
time/
```

- `error/` — the one error type a program's units meet in: a unit's typed
  error kept whole with its kind and stable code. Imports no unit.
- `time/` — time as a program records it: a clock a test can pin and one
  timestamp format, using `error` for error kinds.

## `cw-fs` — private file access and a lock

Owns file access for a program's private data directory: durable writes,
bounded reads, owner-only checks and one advisory lock with a deadline.
Mechanism only; it knows no record and no file name. May import `cw-base`.

```
dir/
error/
file/
inspect/
lock/
sync.rs
```

- `dir/` — private directories, trusted root paths, sorted listing, staged tree exchange
  with generation-checked reads and non-replacing renames (Linux and macOS), which refuse
  a taken name. The one exception is on macOS, where a destination naming the source is
  not refused: the same path stays as it is, and a case-only spelling can take effect on a
  case-insensitive volume. The parent is still synced there, and a failed sync is reported
  as an unsynced rename. Uses `error`, `file`, `inspect` and `sync`.
- `error/` — file operation errors and lock-holder details, using
  `cw-base` for error kinds.
- `file/` — file writes, bounded reads and removals, using `error`, `inspect`
  and `sync`.
- `inspect/` — checking entry types, ownership and permissions, using
  `error` for refusals.
- `lock/` — exclusive advisory locking with a deadline, using `error`,
  `file`, `inspect` and `cw-base`.
- `sync.rs` — parent directory lookup and flushing for durable name
  changes, using `error` for failures.

## `cw-testkit` — test isolation

Owns test isolation for command-line tools: a private temporary root, a
child command built from a cleared environment, and a golden-file harness.
It is meant as a dev-dependency for downstream projects' tests; no crate in
this workspace takes it yet. May import no other kit crate.

```
child/
error/
golden/
root/
```

- `child/` — the child command built from a cleared environment. Imports no unit.
- `error/` — the one error type and the golden update variable. Imports no unit.
- `golden/` — the golden harness: output compared with checked-in files, using `error`.
- `root/` — the private temporary root a test runs in, using `child` and `error`.

## `cw-supervise` — bounded child runs

Owns running a child process within bounds: in its own process group, with
a required deadline, a polite-then-forced stop, a final group-sweep attempt,
and capped output. For a spawned child, after that attempt it bounds the leader
reap wait to 2 s; on the normal path it then drains output for up to 2 s. The
last live run releases held default stop signals after spawned runs finish
those attempts and normal-path drains. A pre-spawn interruption or error can
release a hold without a child to sweep or reap. A leader still pending after
the bounded wait transfers to a background collector and can outlive that
boundary. `Outcome::swept` reports verified cleanup and leader reap for a
spawned child, or true when a held signal prevented spawn. May import no other
kit crate.

```
env/
error/
run/
signal/
stop_signal.rs
```

- `env/` — clear a child's environment and pass only what the caller names.
  Imports no unit.
- `error/` — what a run fails with. Imports no unit.
- `run/` — one bounded run of a child process: the builder and what it
  returns, using `error`, `signal` and `stop_signal`. Owns the macOS group membership probe in `run/group/darwin.rs`.
- `signal/` — process-wide holding, restoration and redelivery of default
  stop signals, using `stop_signal`. Owns the crate's unsafe POSIX signal calls.
- `stop_signal.rs` — the `StopSignal` value type and its signal name,
  compiled on every target. Both `run` and `signal` use it; it imports no unit.

## `cw-git` — bounded Git calls and object reads

Owns Git invocation and object output formats for one repository. May import
`cw-base` and `cw-supervise`.

```
call/
error/
object/
profile/
property.rs
run/
test_support/
```

- `call/` — one Git subcommand, with its options and operands assembled by role, using `error`.
- `error/` — typed Git failures, their shared error kinds, and the full object id value used in errors and object reads, using `cw-base` and `cw-supervise`.
- `object/` — typed readers for commits, trees and blob batches using full object ids, using `call`, `error` and `run`.
- `profile/` — the sealed and operator environments for Git children, using `call` and `cw-supervise`.
- `property.rs` — the fixed-seed runner for the crate's own property tests. Imports no unit.
- `run/` — one repository's Git commands and their supervised replies, using `call`, `error`, `profile` and `cw-supervise`.
- `test_support/` — a temporary Git repository with isolated configuration for tests, using `error` and `run`.

## `cw-sqlite` — one private SQLite database

Owns one private SQLite database for a command-line tool: a writer or a
reader opened per call, fixed pragmas, one write transaction, and an
append-only list of migrations keyed on the schema version. Mechanism only;
it knows no table and no record. May import `cw-base` and `cw-fs`.

```
connection/
db/
error/
migration/
sqlite/
test_support/
```

- `connection/` — opening a connection: a writer for writes and a reader
  for reads; no pool. Also the schema preflight's own read-only walk of the
  write-ahead log, using `cw-fs`, `error`, `migration` and `sqlite`.
- `db/` — the database a project names once, and what it does, using
  `connection`, `error` and `migration`.
- `error/` — what a database operation fails with, using `cw-base` and `cw-fs`.
- `migration/` — the schema as an ordered, append-only list of steps, using
  `error` and `sqlite`.
- `sqlite/` — shared low-level deadlines, pragma operations and checkpoint
  attempts, using `error`. Both `connection` and `migration` use it; it
  imports neither.
- `test_support/` — for a project's own tests, behind the `test-support`
  feature: a database in a temporary root, and staging at an older schema
  version, using `db`, `error` and `migration`.

## `cw-app` — the command chokepoint

Owns the one path from any surface to a program's commands: the context a
command runs in, the environment captured once, and an append-only audit
log. May import `cw-base` and `cw-fs`, and `rustix` for the host's effective
user ID (`audit/host.rs`, Unix only) and pseudoterminals in tests.

```
audit/
confirmation/
env/
error/
exec/
origin.rs
testing.rs
```

- `audit/` — the audit log: one line per mutating command, or one pair per
  item of an itemized command. Each line carries the host's effective user ID
  beside the self-reported actor, using `cw-base`, `cw-fs`, `error` and
  `origin`.
- `confirmation/` — one bounded exact-text read from terminal stdin and
  its one-use confirmation. The CLI supplies prompts and display decisions.
  Imports no unit.
- `env/` — the process environment, read once, using `error`.
- `error/` — what this crate fails with, using `cw-base` and `cw-fs`.
- `exec/` — the chokepoint: the one path from any surface to a program's
  commands, using `audit`, `cw-base` and `origin`.
- `origin.rs` — the surface and claimed actor a command came from, using
  `audit`.
- `testing.rs` — a test helper that fails when an itemized command succeeds
  having written without admitting its audit items, using `exec`.

## `cw-cli` — command-line surface mechanism

Owns what every command line repeats, as mechanism: one terminal decision,
a sink whose standard output carries only the payload, error rendering with
the exit code from its kind, logging to standard error, and grouped root
help. May import `cw-base` and `cw-app`.

```
completion.rs
error/
help/
logging/
output/
terminal/
```

- `completion.rs` — static shell completion generation from the program command tree, using `output`.
- `error/` — how a failure is shown and what the process exits with, and
  the typed error this crate fails with, using `cw-base`, `output` and
  `terminal`.
- `help/` — the root help, grouped, and the check that keeps its summaries
  short. Imports no unit.
- `logging/` — tracing to standard error, at the level the program log
  variable names, using `cw-app` for the environment and `output` to escape
  control characters.
- `output/` — the sink: the only path from a command to standard output and
  standard error, using `error` and `terminal`.
- `terminal/` — the one terminal decision: colour, width and output mode,
  using `cw-app` for the captured environment.

## `cw-mcp` — Model Context Protocol server

Owns a Model Context Protocol server over standard input and output,
serving a program's commands as a list of typed tools through the same
entry point its command line calls. May import `cw-base` and `cw-app`.
The protocol SDK and the async runtime stay private inside `wire/` and
appear in no public signature.

```
error/
payload/
server/
testing/
tool/
wire/
```

- `error/` — what this crate fails with, using `cw-base`.
- `payload/` — what a client receives from a tool call: a wire contract, using
  `cw-base`.
- `server/` — the server: a checked list of tools over a program's runtime,
  served over standard input and output, using `cw-app`, `error`, `tool` and
  `wire`.
- `testing/` — an in-process harness for wire tests, behind the
  `test-support` feature, using `error`, `server` and `wire`.
- `tool/` — a tool: what a client can call, and the function that answers
  it, using `cw-app`, `cw-base` and `payload`.
- `wire/` — the protocol and the runtime, kept private: the only folder
  that names the SDK or the runtime, using `cw-app`, `cw-base`, `error`,
  `payload`, `server` and `tool`.

## `cw-redact` — one-shot and streaming redaction

The immutable redactor consumes values supplied by its caller. It may import
`cw-base` for error kinds. It reads no environment and has no global registry.

- `value/` selects named values and prepares encoded forms, using `error`.
- `rule/` compiles credential shapes and identifies their secret captures,
  using `error` and `scan`.
- `scan/` matches overlapping forms and combines findings in source coordinates,
  using `error`, `rule` and `value`.
- `render/` validates markers and applies them to text, byte buffers and JSON,
  using `error` and the crate root's `Redactor`.
- `stream/` keeps overlapping live matches intact across chunks and feeds finalized lines and PEM blocks to the renderer, using `error`, `scan` and the crate root's `Redactor`.
- `error/` classifies configuration and pending-byte failures without exposing the input, using `cw-base` for error kinds.

## `cw-sandbox` — process confinement

Owns the compilation of a confinement and its attachment to a command: path
rules, inherited descriptors, Linux Landlock, Linux Bubblewrap and macOS
Seatbelt. It does not run the child. It also owns the broker: the socket a host serves its confined
child on, and the check of who is calling. May import `cw-base`, `cw-fs` and
`cw-supervise`; it uses `cw-supervise` for one thing, the bounded trial run of
the Seatbelt and Bubblewrap probes.

```
broker/
bwrap/
error/
fd/
landlock/
path/
process/
rule/
seatbelt/
```

- `broker/` — a per-run socket directory, the bounded listener, peer authentication against the sandbox the caller spawned, and the client's one exchange, using `cw-fs`, `error`, `path` and `process`. Owns the socket-credential calls in `broker/peer.rs` and carries opaque bytes: a request's meaning is the caller's.
- `bwrap/` — the Bubblewrap plan: the read-only host start and the empty root, the mounts a rule list compiles to, narrow write grants and their paths on disk, the mask and hide clauses with the mount table reader, descriptor binds, the trusted wrapper and the probe, using `error`, `fd`, `path` and `rule`, and `cw-supervise` in the probe. Reads `/proc/self/mountinfo` in `bwrap/mount.rs`, and goes through `/proc/self/fd` in `bwrap/descriptor.rs` and `bwrap/git.rs`. Owns the `open`, `fstat` and `pre_exec` calls in `bwrap/descriptor.rs` and the identity drop in `bwrap/probe/linux.rs`, Linux only. Writes no mount of a caller's policy: caches, credential paths and runtime tables arrive as arguments or through `Plan::raw`.
- `error/` — why a confinement could not be compiled or applied, with its error kinds, using `cw-base` for error kinds.
- `fd/` — handing a child chosen descriptors at fixed numbers, using `error`. Owns the `pre_exec` hook that maps them.
- `landlock/` — the ABI check, grants, the carve-out that makes a deny from allows, the boundary and the ruleset, using `error`, `fd`, `path` and `rule`. Owns the Landlock syscalls in `landlock/ruleset.rs`, Linux only.
- `path/` — the physical location of a path that need not exist, and creating a write root there, using `error`.
- `process/` — a process's start key and parent, and on Linux the pid namespace beneath a process. Owns the `/proc` reads in `process/linux.rs` and the `proc_pidinfo` call in `process/macos.rs`. Imports no unit.
- `rule/` — the path glob grammar, an ordered rule list, and expansion against the filesystem, using `error` and `path`.
- `seatbelt/` — SBPL escaping and filters, the profile writer, the pins on a denied path's writable ancestors, the trusted wrapper and the apply probe, using `error`, `path` and `rule`, and `cw-supervise` in the probe. Owns the `sandbox_check` call in `seatbelt/probe/macos.rs`, macOS only. Writes no clause of a caller's policy: system paths and credential denies arrive through `Profile::raw`.

## Standing against the v5 and v6 architecture rules

This is a standing note, not a deviation record. Per Adopting v5 and
Adopting v6 in STD-02, the R39 to R44 rules with the v5 forms of R1, R2, R6,
R7 and R18, and the R45 to R47 rules with the v6 form of R7, bind a new project
and any restructuring of an existing one; this workspace records where it
stands until it restructures and is not required to restructure in order to
re-pin.

The crates here are foundation and mechanism kit (R4 and R5), not a layered
product: `cw-base` holds the shared error and clock with no file,
environment or process use, and `cw-fs`, `cw-sqlite`, `cw-supervise`,
`cw-testkit`, `cw-git`, `cw-app`, `cw-cli`, `cw-mcp`, `cw-redact` and `cw-sandbox` hold reusable
mechanisms
with no product domain, operation or composition of their own. The product
layering rules therefore have no product layer to bind yet: there is no
domain crate holding records and rules, no application crate holding one
entry point per subject, and no composition crate joining configuration and
adapters.

What holds now: the crate graph is acyclic and follows the declared order,
checked by `scripts/check-dependency-direction.sh`; `cw-sqlite` is the
storage mechanism unit and `cw-fs` the file mechanism unit, each importing
contract types only in the R40 direction; and the unit map is checked by
`scripts/check-architecture-map.sh` for names and paths, not for what a unit
imports.

What does not hold now: STD-02 §R39 also binds the top-level modules of a
crate, and the module graph has four cycles, each a pair of modules that
import each other. The entries above name what each module imports; the
cycles are:

- `cw-app`: `audit` and `origin` (`origin.rs` uses `audit`, and
  `audit/pending.rs` uses `origin`).
- `cw-cli`: `error` and `output` (`error/render.rs` uses `output`, and
  `output/mod.rs` uses `error`).
- `cw-mcp`: `server` and `wire` (`server/tool_list.rs` calls `wire`, and
  `wire/serve.rs` uses `server`).
- `cw-redact`: `rule` and `scan` (`rule/mod.rs` uses `scan`, and `scan/mod.rs`
  uses `rule`).

Items a crate root defines itself are not module edges, so they are not
counted here: `cw-redact`'s root defines `Redactor`, which `render` and
`stream` import through `crate::`.

What a future restructure must meet: put records and pure rules in domain
units (R2, R40, R41), one entry point per operation in application units
sliced by subject (R2, R45), exactly one composition unit that only
constructs (R2), surfaces that only parse, call one operation and render
(R2), ports defined by the caller and implemented in composition or an
adapter (R42), legacy and upgrade readers quarantined to one unit called
only at open or upgrade (R44), no model or agent provider calls in a tool
(R46), subjects kept whole instead of scattered to dodge input and output
(R47), no cycles at any level with an order declared inside any layer past
about ten units (R39), and crate splits justified by a build or dependency
need with persistence as its own crate from the day a storage-driver
dependency is taken (R7).
