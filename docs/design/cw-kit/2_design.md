---
title: cw-kit — Design
owner: claude
created_date: 2026-12-08
updated_date: 2026-12-25
status: Accepted
feature: cw-kit
doc_role: design
summary: The rule for what may enter the kit, then for each crate what it holds and, where the earlier copies disagreed, which behaviour the kit took and from where. `cw-fs` `rename_new` refuses a taken name and never replaces another entry; on macOS the one exception is a destination that names the source, which is not refused, leaving the same path as it is or applying a case-only spelling on a case-insensitive volume, and a failed parent sync is still reported as an unsynced rename. The summary also covers the edges between crates, what a project crate may name, the frame the kit serves, and what no longer holds from the umbrella proposal.
---

# cw-kit — Design

Read the [overview](1_overview.md) first. This is the current design: what the code in `crates/cw-*` does, with the rationale of the umbrella proposal that is still live. A crate's README is the reference for its calls; this document keeps what a README does not: the entry rule, the cross-crate rules, and the reason for each choice between the copies the kit replaced. The choices that needed a decision are in the [decisions](4_decisions.md). Behaviour is described as the code has it; the "From" column names the project or incident a behaviour was taken from.

## 1. What may enter the kit

A part enters only when all four hold:

1. **It is mechanism.** It names no record, command, rule, message or error code of any project.
2. **Two or more projects already wrote it**, or the frame itself calls it.
3. **Its crate has a dependency reason** ([STD-02](../../standards/STD-02-architecture-and-errors/STD-02.md) §R7): a heavy build, a dependency others must not inherit, or an edge that must be checkable. `cw-sqlite` is its own crate because bundled SQLite is a long build; `cw-mcp` because it carries a runtime; `cw-cli` because it carries `clap` and `tracing-subscriber`; `cw-app` because it needs `cw-fs` but neither SQLite, `clap` nor a runtime.
4. **It has a subject.** Each crate is folders named for what they hold. There is no `util`, `helpers` or `common` anywhere in the kit.

Ids are left out of the kit: every project has its own scheme and nothing is shared.

## 2. cw-base

No files, no environment, no processes; `scripts/check-dependency-direction.sh` fails when `cw-base` names `std::fs`, `std::env` or `std::process`, and that is the whole guard — it does not forbid the clock. Constructing `Clock::system()` reads nothing; each `Clock::now` on it reads the operating system's clock (`OffsetDateTime::now_utc()`); `Clock::fixed(at)` never reads and always answers `at`. Depends on `thiserror` and `time`.

**`error/`.** One `Error { kind, code, cause }` and a `Kind` of `Usage`, `NotFound`, `Refused`, `Busy`, `Corrupt`, `Incompatible`, `Config`, `Io`, `Internal`.

- A unit keeps its own typed `thiserror` enum and writes one `From` impl beside it stating the `Kind` and the stable code ([STD-02](../../standards/STD-02-architecture-and-errors/STD-02.md) §R10 to §R12). `Error` keeps the typed cause whole, so a surface can `downcast_ref` it for a remedy.
- **Codes belong to the project.** A kit crate's error has `kind()` and no code: a store wrapping `cw_fs::Error::Locked` names it, for instance, `store_locked`, because the code is that project's contract.
- **`Usage` is in `Kind` because two readers act on it.** `cw-cli` exits 2 for `Usage` and 1 otherwise; `cw-mcp` marks `Busy` retryable. Before `Usage`, every kind exited 1 and `Kind` decided nothing; one project had needed a usage error a command can raise and had written its own exit mapping.
- `Kind` is not `#[non_exhaustive]`: a new kind is meant to break every match that decides on it.

**`time/`.** `Clock`, a value a test can pin, and one timestamp format, RFC 3339 in UTC: building `Clock::system()` reads nothing, each `Clock::now` on it reads the operating system's clock, and `Clock::fixed(at)` always answers `at` without reading. The copies injected a closure or a trait, and one store still called `now_utc()` directly, which is the gap a shared type closes. All the projects already stored RFC 3339 UTC, through two time crates.

## 3. cw-fs

Depends on `cw-base`, `thiserror`, `tempfile`, and on `rustix` for Unix. Locks use the standard library's `File::try_lock` (`flock` on Unix, `LockFileEx` on Windows), so `fs2` and `fs4` are not in the tree.

Calls: `write_atomic`, `create_new`, `append`, `read` and `read_tail` (both capped), `list`, `remove`, `create_private_dir`, `inspect_file`, `inspect_dir`, `dir::private_root`, `dir::create_private_dir_no_follow` (Unix only), `stage_copy` with `StagedDir::publish`, `read_consistent`, `rename_new`, and `Lock::acquire(path, label, wait)`.

`dir::private_root` checks ancestors on Unix: each must be owned by root or the effective user, and shared-writable ancestors must be sticky; native Windows relies on the caller to protect ancestors. The Unix-only `dir::create_private_dir_no_follow` creates a path without following links. `stage_copy` copies a private tree into an editable sibling that one atomic exchange publishes, and `read_consistent` retries a read that a publication raced; both were added after the proposal and are described in the [cw-fs README](../../../crates/cw-fs/README.md#directory-generations). `rename_new` moves a directory to a name nothing occupies, without replacing anything. The one exception is macOS, where a destination that names the source is not refused: the same path stays as it is, or a case-only spelling takes effect on a case-insensitive volume, and the parent is still synced, so a failed sync is `RenameError::Unsynced`. The no-replace operation is available on Linux and macOS and may be unsupported by a filesystem. A failed `rename_new` has its own `RenameError`, not an `Error`. A failed publish is a `PublishError` of its own, not an `Error`.

Where the five copies differed:

| Matter | The kit | From |
| --- | --- | --- |
| Durable replace | Temp file in the same directory, sync, rename, sync the parent | all five |
| Parent sync on a filesystem that cannot | `EINVAL` and `ENOTSUP` are tolerated; any other failure is an error | nebula |
| Never-replace create | `persist_noclobber` | scribe, orbit-research |
| Opening a file to read | `lstat`, then open (`O_NOFOLLOW`, `O_NONBLOCK`, `O_CLOEXEC` on Unix; ordinary `OpenOptions` on native Windows), then check the descriptor. On native Windows, the pre-open `lstat` rejects a symlink already present at the final path component; descriptor metadata checks that the opened target is a regular file. Because the open has no enforced no-follow option, a symlink installed after the pathname check can be followed, and the descriptor check cannot tell that the target was reached through a link. On Unix, a link, FIFO, socket, device or directory is refused without blocking | nebula; orbit and orbit-research in part |
| Reading | Always capped; the caller states the cap | nebula, scribe |
| Mode check on load | Any group or other bit is refused, with the `chmod` that fixes it in the error | scribe. [STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R9 requires only "not group- or world-writable"; the kit creates everything owner-only (§R8), so anything wider was changed by someone else |
| Finder files | `.DS_Store` and `._*` are not listed and never count as state | scribe |
| Lock mechanism | An OS advisory lock on a file that is never deleted, so the kernel releases it when the holder dies ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R6) | all five |
| Lock file safety | Opened via `open_regular` (pre-open `lstat` and descriptor type checks on every platform, with `O_NOFOLLOW`, `O_NONBLOCK`, `O_CLOEXEC` on Unix and `OpenOptions` on native Windows); on Unix, path-identity (`symlink_metadata(path)` matching `(dev, ino)` of the open file), owner, mode and single hard-link (`nlink() == 1`) checks all run before the wait and again once the lock is taken, refusing a removed or replaced lock file with `Error::Io`. All four checks are skipped on native Windows | orbit (ORB-12029, ORB-11953), nebula |
| Waiting | A deadline is required. Polling starts at 1 ms and doubles to 20 ms | orbit (ORB-15797), which doubles from 1 ms to 10 ms; the kit stops at 20 ms. orbit-research's two unbounded locks have no equivalent |
| Holder record | One JSON line (pid, start time on Linux, time, label; STD-03 §R7 requires pid, time and label), written after acquiring and cleared on release. Diagnostic and fail-open: a failure to write it leaves the lock held and is reported by `Lock::holder_error()` | orbit, nebula. The template left it |
| Naming the holder in a timeout | Only when the recorded process is alive, as far as the platform can tell: Linux checks PID and `/proc/<pid>/stat` start time (refusing exited processes, zombies, reused PIDs, and records without a start time); macOS and other Unix record no start time and check via signal 0 that the PID is a process of this user (excluding another user's PID, where `test_kill_process` returns `EPERM`), so an unreaped zombie or a same-user process that reused the PID may be named; native Windows never names a holder, this process included (the holder's lock covers the record and there is no liveness probe). Nothing decides ownership from the record | the template, whose audit found a timeout naming a finished process |
| Two threads of one process | The second waits like another process: every acquire opens the lock file again, and the lock belongs to the open file | all five |
| The same thread acquiring twice | Refused at once with `Error::Reentrant`, from a per-thread record keyed by device and inode on Unix (catching any spelling of the same file) and by `std::path::absolute` path as spelled elsewhere (so on native Windows another spelling of the same file waits out the deadline and fails with `Error::Locked`). Without it the thread waits out its own deadline | new. Orbit hit this as a deadlock (ORB-10988); orbit and nebula count depth instead (see [section 11](#11-adoption)) |
| Windows | WSL2 uses Linux and is supported; native Windows is compile-checked only and locks work. The pre-open `lstat` rejects a symlink already present at the final path component; ordinary `OpenOptions` has no enforced no-follow option, and descriptor metadata checks the opened target's type without identifying whether a link was followed. Owner, mode and hard-link-count checks are skipped; directory sync is a no-op; lock timeouts never name a holder (this process included); and same-thread re-entry is caught only for the same absolute path spelling | scribe, the template |

Typed error: `Io { action, path, source }`, `Locked { path, holder, waited }`, `Symlink`, `ForeignOwner`, `Permissions`, `NotRegular`, `TooLarge`, `Reentrant`, each with `kind()`.

Left out: shared locks, writer priority and the directory lock (orbit only); descriptor-relative `*_beneath` calls (orbit and scribe each had one, for different operations).

## 4. cw-sqlite

Depends on `cw-base`, `cw-fs`, `rusqlite` (bundled), `thiserror`, and on `rustix` for Unix (`tempfile` only behind `test-support`). It re-exports `rusqlite`, so a project names one version, and only its store crate names it at all; four projects had been on three versions.

Calls: `Db::new(path, MIGRATIONS).lock_wait(wait)`, then `db.write(|tx| …)`, `db.read()`, `db.read_strict()`, `db.read_snapshot()`, `db.open_writer()`, `db.preflight()`, `db.check()`, `db.checkpoint_truncate()`.

Sized for a command-line tool: a connection is opened per write and per read; there is no pool. Where orbit and scribe differed:

| Matter | The kit | From |
| --- | --- | --- |
| Before opening | The file and its `-wal` and `-shm` are inspected through `cw-fs`; a new database is created `0600` before SQLite sees it | both |
| Open flags | Read-write, no create, no mutex, no follow | scribe; no follow from orbit |
| Journal mode | WAL. The switch is retried until the wait runs out, because SQLite does not call the busy handler for it; a database that stays out of WAL is an error | scribe |
| `synchronous` | `FULL` | scribe. Orbit moved its task registry to `FULL` after `NORMAL` lost acknowledged writes on a hard reset |
| `foreign_keys` | On, with a per-migration guard that turns it off for a step that needs to | orbit |
| WAL files after the last close | Kept (`PersistWal`), so a read-only reader finds them | scribe |
| Setting a pragma | Plain SQL, not `rusqlite`'s helper, which reads the schema and fails on a read-only directory | orbit |
| Busy handling | The crate's own clock-bounded handler, one deadline per call, in place of SQLite's `busy_timeout` (which counts planned sleeps and never reads the clock) | scribe's `busy_timeout`, tightened |
| Write transactions | Always `IMMEDIATE`; the schema version is re-checked under the write lock | scribe. Orbit's ledger notes `SQLITE_BUSY_SNAPSHOT` under `DEFERRED` |
| Readers | Read-only and `query_only`. In a writable directory, shares the `-shm` index and falls back to a read-only index (`readonly_shm=1`) when `-shm` cannot be shared, never using `immutable=1` (SQLite may still create a missing empty `-wal`, or `-shm` on the shared path). In a non-writable directory (such as a copy on a read-only mount), opens `-shm` read-only and, when the WAL cannot be read that way, retries as `immutable=1` (`Reader::immutable()`) only if `-wal` has no content, refusing when `-wal` has content | both |
| Schema version | `PRAGMA user_version` | scribe. Orbit's ledger table serves a fleet on mixed versions |
| Migrations | An ordered, append-only list of SQL or function steps ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R23). Each runs in an `IMMEDIATE` transaction that re-reads the version first, so two writers racing on a new database each run a step once | both |
| A database newer than the binary | Refused, for readers and writers (STD-03 §R10) | scribe |
| Errors | Busy or locked becomes `Locked`; not-a-database or corrupt becomes `Corrupt`; a newer format becomes `Incompatible`; the rest keep action, path and source | both; the corrupt class from scribe |
| Statements | `prepare_cached` | orbit |

`read_snapshot` pins SQLite’s shared main-file lock before handing off to the strict WAL reader. If a companion is missing it instead takes SQLite’s exclusive lock, rechecks the files and copies the main file through the same VFS handle only when there is no WAL content or rollback journal. A file this process may not write cannot give that lock and is refused with `Error::ReadOnly`: with a weaker lock, a program whose `-wal` somebody deleted would go unnoticed and its last commits be missing without a word. It releases the lock before returning a read-only in-memory snapshot. This takes one image of memory but permits a later writer and never assumes a writable source is immutable. See the [reader contract](../../../crates/cw-sqlite/README.md#checkpointed-snapshots).

Added after the proposal, each with its own design where it needed one: `read_strict` (opens `-shm` read-only with `readonly_shm=1` and checks for `-wal` and `-shm` by name before SQLite opens anything, refusing with `Error::WalUnavailable` if `-shm` needs recovery. With either file missing it first runs a diagnostic probe, which is not a reader and returns no row: SQLite opens the main file alone with `immutable=1` and reads its header and schema (`SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)`); a corrupt result is `Error::Corrupt`, a `-journal` beside the database suppresses the probe, and with a nonempty `-wal` only a file SQLite identifies as not a database is `Error::Corrupt`. Otherwise a missing file is `Error::WalUnavailable`, which does not certify data pages, since the probe reads only the header and schema; creates and changes no file except that it shares an already-writable `-shm` mapping—and may update read marks—if another connection in the same process holds one, while mapping `-shm` read-only first blocks same-process writers until all connections close, and SQLite may still create sidecars if the last other connection removes them between the pre-open check and SQLite's open) and `preflight` (checks whether the store is newer than this build without creating or changing any file or taking a lock: it checks names like `-journal` without opening them, opens the main file read-only through SQLite with `immutable=1`, and opens `-wal` directly read-only to walk its frames, never opening `-shm` or a SQLite connection on the log so same-process writers keep their writable `-shm`; see [sqlite-schema-preflight](../sqlite-schema-preflight/1_overview.md)), `open_writer` and the `Writer` it returns, `checkpoint_truncate` and `Step::checkpoint_truncate_before`, and `secure_delete` as an option, off by default (scribe needs it for forgetting text and no other project does).

Conventions the example shows, with no code in the kit: `STRICT` tables, RFC 3339 UTC text timestamps, JSON in text columns with a `json_valid` check.

Left out: a reader pool, forward-compatible read-only opens and per-feature ledgers (orbit only, a long-running system's needs); a thread-local write scope (scribe only; one store write per flow removes the need); a backup before migrating (neither project had one). Savepoints are not a helper, but a caller that needs them opens a `Writer` and manages them on its `Connection`.

## 5. cw-app

Depends on `cw-base`, `cw-fs`, `serde`, `serde_json`, `getrandom`, `thiserror`, `time`, and on `rustix` on Unix. It holds the runtime that the template had built inside its core.

**The `App` trait.** A program supplies one `App` with its `State` (what composition built: the store, the config), `Command`, `Outcome`, `Error: Into<cw_base::Error>`, and four functions: `audit(&Command) -> Option<AuditMeta>` (`None`: read-only; otherwise single-record or itemized), `subject(ctx, &Command)` (the record a mutating command is aimed at, resolved before it runs; default `None`), `run(ctx, Command)`, and `target(&Outcome)`.

**`exec` is the one path** from any surface to an app (STD-02 §R24). For a mutating command it appends a started audit line and refuses the command when that append fails; then it runs the command, translates the error once, and returns a `Finished`. The surface renders the result, then calls `settle()`, which appends the outcome line under the same id; a failure to write that line comes back as an `AuditWarning` for the surface to print, because the command has already run. A `Finished` replaces the callback the template's `exec` took, so core no longer orders output. Read-only commands write nothing and take no lock.

**Itemized commands.** One hook invocation in scribe can write one record and refuse another under a single reply, a group add can join several sessions in one transaction, and a hook that changes nothing must leave no line. So a command may declare `AuditMeta::itemized`:

- `exec` writes nothing before it runs and never calls `subject` or `target`.
- The app calls `ctx.audit().admit(items)` inside its transaction, after its last write and before the commit. An item is a subject and its result: written, or refused with a stable code. Each item gets its own id; all the started lines go out in one append under one hold of the lock. When the append fails the error is `audit_start_failed`, with the typed `cw_app::Error` as its cause; when an id cannot be generated it is `audit_id_failed`. Either way no outcome line is written, and the app returns the error so the transaction rolls back. Two programming errors are kind `internal`: `audit_not_itemized` (a single or read-only command admits) and `audit_admitted_twice` (a second `admit` in one command).
- **Why the commit.** Nothing in a transaction is durable until it commits, so a start written there keeps the write-ahead guarantee: no committed write lacks its line, and a failed append refuses the write. By then the run knows what it changed, so a no-op was never started, and a new record's id is on its started line.
- **Outcomes follow the reply.** By default the surface settles the batch after the reply. When `run` returned `Ok` each item's outcome is the one admitted; when it returned `Err` every admitted item is a failure with the command's code, so a rolled-back write never reads as a success. A failure with nothing admitted writes one standalone failure line, except after a failed `admit`, which leaves the log alone.
- **`Batch::committed()` writes at the commit.** It is for a command whose commit is not its last fallible step, such as one that commits step by step around model calls. Calling it writes the outcome lines at once, in one append, each item's result as admitted. A later failure of `run` does not rewrite them, and settle adds none. A failed write there is the `AuditWarning` that settle returns.
- **Not enforced.** `cw-app` does not own the transaction, so nothing makes an app call `admit` before it commits. `testing::exec_admitting` fails when an itemized command succeeds having written without admitting.

**The subject is known before the command runs.** `exec` calls `subject` only for a mutating, single-record command, before the started line. It returns the id resolved against the app's own state, or `None`. It reads and cannot fail the command. The started line carries the id, so a refused command and one that never returned are both attributable. On success `target` wins when the outcome names a record (a new id); otherwise the subject stays.

**An instructed command names the turn it ran on.** Two optional line fields, `instruction_session` and `instruction_message`, hold the id of the session that holds the instruction an agent's write ran on and the id of the message in it. A single-record command notes them as it resolves them (`ctx.audit().instruction_session(id)`, `instruction_message(id)`); `exec` writes them on the outcome line whether the command succeeded or was refused after the message was found. An item carries them with `Item::on_instruction`, on both of its lines. Two named fields, not a map of extra ids: every field of the line is named, documented and versioned, so a reader knows the shape from the format number, and the identifier test only bounds damage (a short title passes it), so two fields put that risk at two call sites where a map would add one per key an app invents. The app owes a resolved id, never the selector that was typed, and the instruction's words never reach the kit.

**`Origin`** is the surface (`cli`, `mcp`) and what the client said about itself. It is written to the line as the self-reported actor, a claim and never identity; the host's `euid` is stamped beside it (see the [audit-host-identity decisions](../audit-host-identity/4_decisions.md) for why Windows lines carry none).

**`env/`.** `Env::capture()` reads the process environment once, in `main`, into a value; `Debug` shows names only. Resolving the data directory (explicit root, then `<APP>_ROOT`, then `$HOME/.<app>`) is a pure function of that value. The presentation variables (`NO_COLOR`, `CLICOLOR_FORCE`, `TERM`, `COLUMNS`, `<APP>_FORMAT`, `<APP>_LOG`) are in the same snapshot, so the output code never reads the environment itself. Every variable a program reads is declared once as an `EnvVar`, and `env::table` renders the usage table a program's golden test pins. Scribe, nebula and the template each had this snapshot; Orbit read the environment in about 119 files.

**`audit/`.** The guard, the versioned line format with its upgrade steps, and a reader. Both lines of a mutating command share an id and carry the command, the actor and the subject when there is one, never an argument value or a message. A target, an actor and an instruction id are written only when they read as identifiers of bounded length, and as a placeholder otherwise. The reader pairs the lines; a started line with no outcome reads as `Unknown`, never as success or failure. The log is an append-only file under its own lock, so a command that timed out on the store still records its failure, and the project's store holds no audit repository. The format is now at version 6; formats 1 to 5 upgrade through declared steps and older lines read with the newer fields absent.

## 6. cw-cli

Depends on `cw-base`, `cw-app`, `clap`, `serde`, `serde_json`, `thiserror`, `tracing`, `tracing-subscriber`, `unicode-width`, and on `rustix` for the terminal size on Unix.

| Folder | Holds | Choice between copies |
| --- | --- | --- |
| `terminal/` | One decision, made once from the captured environment and `isatty`: colour, width, format. The probe behind it also says whether a person can answer a question | nebula's single decision. `CLICOLOR_FORCE` is honoured (STD-01 §R17); nebula did not |
| `output/` | The sink: stdout is payload only; table, plain and JSON modes; tables measured in display columns and fitted to the terminal; control characters escaped | scribe and the template. A closed stdout latches shut and exits 0 after the command finishes its commit, as nebula does |
| `error/` | `error: <message>` or one JSON object `{error, code, hint}` on stderr; the exit code from `Kind` | nebula's envelope: `hint` is a field, `null` when absent. scribe and the template appended the hint to the message |
| `logging/` | `tracing` to stderr, level from `<APP>_LOG`, default `warn`, never fatal | scribe and the template |
| `help/` | Grouped root help, one-line summaries, and the check that fails a summary over the limit | scribe and orbit each built it |

The terminal decision lives in `src/terminal/` only, and the dependency script fails when another file of the crate asks about terminal state. Left out: NDJSON, log files and rotation (orbit only); a pager (scribe's is a tmux popup). The table-fitting rules are specified in [table-fit](../table-fit/1_overview.md).

## 7. cw-mcp

Depends on `cw-base`, `cw-app`, `rmcp`, `tokio`, `schemars`, `serde`, `serde_json`, and `thiserror`. Orbit's server is about 14,000 lines, about 2,000 of them general; this crate is that part.

- **Transport.** Stdio only. Orbit's TCP listener and SSH proxy are its own.
- **Runtime.** A private `tokio` runtime, so the crate's API is synchronous. Each call runs the tool's synchronous function on a blocking thread, and a panic becomes an error result. `scripts/check-mcp-private-runtime.sh` keeps `rmcp` and `tokio` out of the crate's public API, so a project depends on neither.
- **A tool** is a name, a description, an input type whose schema `schemars` derives, a read-only or mutating mark, and a function. The input schema is the type the handler parses, so the two cannot drift; Orbit built its schemas by hand from a flat list.
- **What the function gets and gives** are three types with private fields: a call (its origin), a reply (the JSON) and a failure (the program's `Error`). Each can learn something later without another break, and the last two carry warnings, in the field `warnings` of the answer. A failed command whose audit line was not written is the case that needs it: the client learns both.
- **Results.** Always structured content, wrapped as a record when the payload is a list (and `{"value": …}` for any other non-object), because two clients Orbit tested need records.
- **Errors.** A failed tool is a normal result marked as an error, carrying `code`, `message`, `kind` and `retryable` (true only for `Busy`). A JSON-RPC error is only for a protocol fault.
- **Tests.** In-process wire tests over a duplex stream, as Orbit had, behind the `test-support` feature (`testing::Harness`).

Left out: federation, toolsets and roles, presentation resources, prompts, the exec handover.

## 8. cw-supervise, cw-git and cw-testkit

- `cw-supervise` has its [own design](../cw-supervise/1_overview.md). The proposal counted nebula's git supervisor and orbit-research's plugin runner among the five subprocess copies; neither was in the original scope, and both are adoption candidates.
- `cw-git` has its [own design](../cw-git/1_overview.md); it was not in the proposal and sits on `cw-base` and `cw-supervise`.
- `cw-testkit` holds what all five copies wrote: a private temp root with a `home/`, a `bin/` and the program's data root; a child command built from a cleared environment with `HOME`, `PATH` and the program's root set (STD-03 §R20; `GIT_CEILING_DIRECTORIES` too, so git never finds a repository above the fixture); and the golden harness with one update variable (`UPDATE_GOLDENS=1`). nebula's run of the whole suite under a hostile `HOME` and `TMPDIR` comes with it as `scripts/hostile-env-test.sh`, which a project copies. It is a dev-dependency and stands alone, so its `Error` has no `kind()`.

## 9. Dependency direction, and what a project crate may name

The edges between kit crates are the table in the [overview](1_overview.md#4-at-a-glance), kept in `scripts/check-dependency-direction.sh` (every dependency kind counts, so no edge hides in a test or a platform) and drawn in `ARCHITECTURE.md`. A new crate adds its row and its place in the same change.

For a project built on the frame:

| Crate | Kit crates it may name | Never |
| --- | --- | --- |
| `<name>` (surfaces) | `cw-cli`, `cw-mcp`, `cw-app` (for `Env::capture` in `main`) | the store, `cw-fs`, `cw-sqlite` |
| `<name>-core` (apps) | `cw-app`, `cw-base` | `cw-cli`, `cw-mcp`, `clap`, a terminal |
| `<name>-store` (persistence) | `cw-sqlite` or `cw-fs`, `cw-base` | an app's rule; the environment |

`cw-testkit` is a dev-dependency of any of them. A project's gates are meant to be one small policy file (its crates, the allowed edges, the few modules allowed to name a dependency such as `rusqlite` only in the store crate, a schema statement only in the schema folder, a process spawn only in one module), read by scripts that arrive with the standards sync; the satellites script is the kit's own instance of that. See [decisions](4_decisions.md#gates-travel-with-the-standards-sync).

## 10. The frame the kit serves

The frame is owned by the Rust CLI template, whose design is the source of truth for its layout; this section keeps only what the kit's design depends on.

```text
<name>          surfaces only: cli/ and mcp/ map arguments to a Command; payload/ maps an Outcome to one JSON shape
<name>-core     the apps: app/<subject>/ (Command, Outcome, Error, one exec, flows, rules); composition builds the state
<name>-store    persistence: contract/ (record shapes), repository/ (one per record, its SQL and row mapping),
                driver/ (one module per storage mechanism, set up once, hands back a handle);
                driver/sqlite/ holds the file name and the open call, and schema/ one module per table plus one ordered step list
```

- **One chokepoint, owned by the kit.** `app::<subject>::exec` forwards to `cw_app::exec`: audit, the clock, the actor and the translation to the one error type happen there for every surface (STD-02 §R24).
- **A surface cannot add a rule.** The CLI handler and the MCP tool are two mappings onto one `Command`, and `--json` output and an MCP result are the same payload.
- **No `<name>-common` crate.** What the template once kept there (`error/`, `fs/`) is the kit's. A project adds one only for something of its own that all three of its crates name.
- **The store's seam for a second driver.** The core reaches a record only through `snapshot.<record>()` and `tx.<record>()`; repositories take queries and return owned contract values; a second driver would turn `repository/<record>.rs` into `repository/<record>/{mod.rs, sqlite.rs, …}`; store tests go through the store's public API only. No trait per repository and no run-time driver choice is built; see the [decisions](4_decisions.md#the-store-keeps-a-seam-for-a-second-driver-and-builds-no-port-for-one-yet).
- **The driver runs no query.** A driver sets one storage mechanism up once and returns a handle; a repository is one record's use of that handle. `schema/mod.rs` is the single append-only step list naming each table's steps in order, because `cw-sqlite` numbers steps by position and a shipped step is never reordered (STD-03 §R23).
- **Module names are singular** (`app/`, `contract/`, `repository/note.rs`), except the names Cargo fixes.

## 11. Adoption

What each project would drop, from the survey. Each adoption is a task in that project's own workspace, and this repository does not track which has landed.

| Project | Drops | Notes |
| --- | --- | --- |
| template | `tmpl-cli-common`, core `runtime/`, the output sink, logging, the store's audit files, test support | First, as the kit's integration test |
| scribe | `fsio.rs`, the open and migrate half of its database module, the output sink, the audit guard | After its restructure by subject. Its audit rows were in SQLite and move to the kit's file |
| nebula | `fs.rs`, `lock.rs`, `lock_holder.rs`, the terminal decision, its git supervisor | No SQLite |
| orbit-research | `atomic_write`, its three locks, the output sink, the plugin runner | Its error envelope changes shape, a contract change for its callers |
| orbit-office, orbit-graph | At least SQLite and file locks | Read only as far as manifests; each surveys its own |
| orbit | Nothing | Reference only |

Open at the proposal and still open here:

1. **A thread that acquires a lock it already holds** is refused (`Reentrant`). Orbit and nebula count depth instead: refusing surfaces a layering mistake, counting hides it and keeps two existing call patterns working. nebula's adoption decides whether a counting form is added.
2. **orbit-office and orbit-graph** were not read beyond their manifests. Either may hold a need that changes `cw-sqlite`.

## 12. What the proposal said that no longer holds

The umbrella's `2_design.md` called its signatures sketches. Where the built crates differ, this folder follows the code:

| Proposal | Now |
| --- | --- |
| Eight crates | Nine: `cw-git` was added, with its own design |
| `Db::read()` and `check()` as the read calls | Also `read_strict`, `preflight`, `open_writer`, `checkpoint_truncate`, `secure_delete`; savepoints reachable through `Writer` |
| `cw-fs` calls without a tail read | `read_tail` added; holder-record writing is fail-open |
| `cw-fs` without a directory exchange | `stage_copy` copies the live tree into an editable sibling, `StagedDir::publish` exchanges that sibling with the live tree once, and `read_consistent` retries a read that a publication raced |
| `cw-app` audit lines of one format with started and outcome | Format 6: adds `instruction_session`, `instruction_message`, `euid` and `self_reported_actor`; `Finished::settle` and itemized `admit` are the shape the sketch pointed at |
| `Env` as a snapshot only | Also `EnvVar` declarations and `env::table` |
| `cw-supervise` on `rustix` with no `unsafe` | `libc` for signal actions, isolated in `signal/`; see the [cw-supervise design](../cw-supervise/2_design.md#6-what-superseded-the-scope) |
| The layout gates as a script every project copies | The kit's own dependency script and architecture-map check live here; the per-project policy file arrives through the standards sync |
| "Settled" quotations and chat provenance | Not carried; the decisions are summarised in [decisions](4_decisions.md), and the proposal remains the historical record |
| Phasing and task references (ORB-28005 to ORB-28010, ORB-28050, ORB-28810) | Built; the crate tasks are done and the history stays in the proposal |
