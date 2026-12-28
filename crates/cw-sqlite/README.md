# cw-sqlite

One private SQLite database for a command-line tool: a writer or a reader opened per call,
fixed pragmas, one `IMMEDIATE` write transaction, and an append-only list of migrations.
Mechanism only: it knows no table and no record. It re-exports `rusqlite` (with SQLite
bundled), so a project names one version of it.

```rust
let db = Db::new(path, MIGRATIONS).lock_wait(wait);
db.write(|tx| { … })?;        // BEGIN IMMEDIATE; commits on Ok, rolls back on Err
let writer = db.open_writer()?; // owned configured, migrated writer for caller-managed scopes
writer.checkpoint_truncate()?;  // outside-transaction PRAGMA wal_checkpoint(TRUNCATE)
db.checkpoint_truncate()?;      // open existing DB and truncate its persisted -wal
let conn = db.read()?;          // read-only; writes no row (may create/rebuild WAL sidecars in a writable dir)
let conn = db.read_strict()?;   // read-only (readonly_shm=1 + sidecar check, or WalUnavailable; see Strict readers)
let conn = db.read_snapshot()?; // also reads writable checkpointed stores missing sidecars
db.preflight()?;                // is the store newer than this build? read-only main (immutable=1) and -wal; no -shm, creates/changes nothing
db.check()?;                    // PRAGMA quick_check, for a doctor command
```

Sized for a command-line tool: there is no pool, and each call opens its own connection.

## What it fixes

| Matter | What it does |
|---|---|
| Before opening | The directory is resolved, and the resolved path is what is inspected, created and opened; the directory itself is trusted, as in `cw-fs`. The file and its `-wal`, `-shm` and `-journal` are inspected through `cw-fs`: a link, another user's file or one with a group or other permission bit is refused. A new database is created `0600` before SQLite sees it. A path that is not valid UTF-8, as given or once resolved, is refused |
| Open flags | Read-write, no create, no mutex, no following a link |
| Journal mode | WAL. The switch's waits, through the busy handler and through the crate's retry of a busy result, end at the call's deadline; a database that stays out of WAL is an error |
| `synchronous` | `FULL`: SQLite syncs the log at every commit, so a committed transaction survives a crash, and a power loss where a sync reaches the disk. On macOS that sync is `fsync`, which leaves the data in the drive's own cache; `PRAGMA fullfsync` is SQLite's default there, off, so a power loss on macOS can lose the last commits |
| A file another program wrote | Taken for suspect, as SQLite advises. Before its first SQL every connection turns on defensive mode and `cell_size_check`, and turns off `trusted_schema`: SQL cannot set `writable_schema`, turn the journal off or write a virtual table's own tables, and a view, trigger, constraint or index of the file runs no function or virtual table that is not marked harmless. FTS5 and SQLite's built-in functions are; an application's own function has to be registered with `SQLITE_INNOCUOUS` to be used there |
| `foreign_keys` | On. A migration step can declare it off while it runs |
| WAL files after the last close | Kept (`SQLITE_FCNTL_PERSIST_WAL`), so a read-only reader finds them. Call `Db::checkpoint_truncate` or `Writer::checkpoint_truncate` outside a transaction to move committed pages into the main file and truncate `-wal` to zero bytes. The `Db` call opens an existing writer, so it runs the opening checks (see the newer-database row) and the steps the database has not had; `Writer::checkpoint_truncate` adds no check. Nothing else limits the log's size: it stays as large as it once was until such a call. Delete the `-wal` and `-shm` with the database, never one without the other |
| Setting a pragma | Plain SQL, not `rusqlite`'s helper, which reads the schema and fails in a read-only directory |
| Lock wait | One deadline for the whole call: the lock wait after the call started, by the clock (`Instant`), at most `i32::MAX` milliseconds (about 24.8 days), as `busy_timeout` capped it. It bounds the waits that go through the connection's busy handler: a lock for the version check before a write and for the writer's own version read, each migration step, any migration WAL-truncate barrier, and the write lock (`BEGIN IMMEDIATE`); the switch to WAL, whose waits end at the same deadline whether SQLite waits through the busy handler (as it can when another connection holds a rollback-journal database) or returns a busy result, which the crate retries. One call can wait at several of those points, and all of them end at the same deadline, so the call stops waiting close to one lock wait after it started, past it by at most the last step's oversleep and one retry; a wait that begins after the deadline fails at once. The busy handler is the crate's own, not SQLite's `busy_timeout`, which counts its planned sleeps and never reads the clock: it reads the clock before each retry, sleeps short steps (1 to 16 ms) that end no later than the deadline, and gives up once it has passed, with `Error::Locked`. Outside the deadline is SQLite's own retry for a WAL read mark (`walTryBeginRead`), which never calls the busy handler: it backs off on its own schedule and, when its retries run out, fails with `SQLITE_PROTOCOL`, reported as `Error::WalUnavailable` by `Db::read_strict` and by `Db::read_snapshot` when both sidecars are present, and as `Error::Sqlite` (not `Error::Locked`) by other calls. A `Reader` keeps the deadline of the `read` call that opened it; inside its snapshot it never waits. A `Writer` from `Db::open_writer` shares one deadline while opening and migrating, and then keeps a clock-bounded busy handler that gives each subsequent lock wait (and each `Writer::checkpoint_truncate` call) up to `lock_wait` |
| Write transactions | `Db::write` always runs `BEGIN IMMEDIATE`, so a write never meets a busy snapshot halfway through. The schema version is checked again under the write lock, before the callback runs. The callback must not run `COMMIT` or `ROLLBACK`. After it returns successfully, the crate checks whether SQLite reports the connection in autocommit mode; if so, it returns `Error::TransactionEnded`. A replacement transaction still open at that check is not detected. The crate commits nothing after that error, but changes SQLite had already committed stay, so neither the error nor the callback's own result shows that the database is unchanged. Callers that manage their own transactions or savepoints can open an owned `Writer` with `Db::open_writer` (dereferencing to `Connection`, with `into_connection`) under the same file, pragma and migration invariants. Its version is checked while it opens, not again later: begin a write with `BEGIN IMMEDIATE`, then read `PRAGMA user_version` and stop if it is not `Writer::version()`, because a newer build may have migrated while the call waited for the lock. A transaction that begins deferred and writes later is not given the lock wait: SQLite fails it at once when another connection is writing |
| Readers | Read-only and `query_only`; a reader writes no row and never checkpoints on close. It holds one read transaction, opened by its version check, so everything it reads is from the version it checked, until the caller ends that transaction. A database at version 0 with nothing in it, as a first writer's is until its first migration step commits, is reported as `Error::Missing`, like an absent file. It holds no lock that blocks a writer, except briefly: on the first attach in a process to a WAL whose index is not initialised, SQLite's own recovery may take its recovery and write locks, even for a reader, and a writer meeting that waits within the lock wait. SQLite maps the `-shm` index once per process, so a reader opens it as a writer in the same process needs it, by the directory. In a directory this process can write, the reader shares the index: SQLite may rebuild the `-shm` (its index, not database content) and creates a missing `-wal` (empty) and `-shm`, owner-only; where a `-shm` this process cannot write rules that out, the index is opened read-only and SQLite may still create a missing `-wal`, owner-only (never `immutable=1`). In a directory this process cannot write (a copy, a read-only mount), a reader takes the files for a copy that nobody writes, and writes nothing. Read a store that is live on the other side of a read-only mount with `read_strict`. There the index is opened read-only, and when the WAL cannot be read that way the main file is opened `immutable=1` and `Reader::immutable()` says so, or the read is refused when the `-wal` has content. SQLite's WAL open asks for read-write on an existing owner-writable `-wal`, falling back to read-only, so it may hold one open read-write; a read-only connection writes nothing through it |
| Strict readers | `Db::read_strict` is an opt-in read for a command that must create and change no file (subject to the same-process shared-index and file-disappearance qualifications below), in a directory this process can write too (`Db::read` there shares the `-shm` index, which SQLite may rebuild, and creates a missing `-wal` or `-shm`). It opens the index read-only (`readonly_shm=1`), as `read` does in a directory this process cannot write, and looks for the `-wal` and `-shm` by name first, because SQLite would create a missing one. It returns the same `Reader` (one snapshot, version check, `query_only`; `immutable()` is always false) and reads the rows committed to the `-wal`, also those of a writer in another process, with the database, `-wal` and `-shm` unchanged in bytes, size and modification time. **Refused case:** a WAL database whose `-wal` or `-shm` is missing, or whose `-shm` needs recovery (its content does not match the log, say), fails with `Error::WalUnavailable` (`Kind::Refused`), which names the database and the missing files. Nothing is created, and no row is given: in a writable directory a writer may exist, so the main file alone is not trusted. A diagnostic SQLite open with `immutable=1` probes the main file header and schema, not every table or index page. Damage detected there is `Error::Corrupt` when no file beside it could complete the database. A `-journal` suppresses the probe; with a nonempty `-wal`, only a file SQLite identifies as not a database is `Error::Corrupt`. `WalUnavailable` does not certify data pages. An ordinary `read` or `write` of the same database creates or rebuilds the files, after which a strict read works; the crate's writers keep both files after their last close, so a database this crate wrote is readable strictly until another tool removes them. If the last other connection removes the files between the check for them and SQLite's open, SQLite may create them, as `read` does. **Same process:** SQLite maps the `-shm` once per process, so a strict reader that mapped it read-only first makes it read-only for the writers of this process while any connection of the process to the database lives: `Db::write` fails with `Error::Sqlite` (`SQLITE_READONLY`) when it takes the write lock, and a write through a `Writer` from `Db::open_writer` fails the same way, both changing nothing. Once the last connection has closed, a writer maps the index writable again, so drop the strict reader before writing. A writer opened first keeps the index writable, and a strict reader in its process shares that mapping, so it may update the read marks in the `-shm`, creating nothing |
| Schema preflight | `Db::preflight` says whether the database is newer than this build, creating and changing no file, also with the `-wal`, the `-shm` or both missing (which `read_strict` refuses) and in a directory or with files it cannot write. A program calls it before its first write of any kind, such as an audit line, when it must refuse a newer store before anything is written beside it, and goes on only after `Ok`. It looks at names without opening them, reads the main file's version through SQLite with `immutable=1` (read-only, no lock, neither sidecar opened), and opens the `-wal` itself, read-only, walking its frames as SQLite's recovery accepts them, repeated commit frames of a padded commit included. It never opens the `-shm` or a SQLite connection on the log, takes no lock, and leaves a writer of its own process its writable index. The files cannot show whether the log's last transaction is visible yet, so it decides from a low and a high bound on the version a reader sees: `Ok` when no reader, now or after a recovery, sees a version past the last step (an absent store, or a file with no bytes, included); `Error::Incompatible`, naming the lowest version, when every reader does; `Error::Unsettled` (`Kind::Incompatible`), naming both bounds and the supported version, when only the log's last transaction records a newer version, usually a newer build's migration with nothing committed after it, until the next commit or checkpoint. A `-journal` beside the database is `Error::RollbackJournal`; a `-wal` in an unknown log format version is `Error::WalUnavailable`. Two looks at the files bracket its reads and it reads again while they differ, until the lock wait, then `Error::Locked`. It returns no version and reserves nothing: the guards stay the writer's own checks, the opening checks (see the newer-database row below) and, under the write lock, `Db::write`'s check or the check an owned `Writer`'s caller makes itself |
| Schema version | `PRAGMA user_version` |
| Migrations | An ordered, append-only list of `Step`s, SQL or a function. Each runs in an `IMMEDIATE` transaction that re-reads the version first, so two processes racing on a new database each run a step once. The runner writes the new `user_version` in the step's transaction, after the step, and then commits. A step that fails with its transaction still open is rolled back, so the version and the schema are as they were. Changes SQLite committed before a step returned may survive either its own error or `Error::TransactionEnded`. A step can declare `checkpoint_truncate_before()` to run `PRAGMA wal_checkpoint(TRUNCATE)` outside any transaction before its `BEGIN IMMEDIATE`, retrying while `busy != 0` until the call's lock wait expires (leaving `user_version` unchanged with `Error::Locked` if blocked, and re-checking `user_version` so racing openers do not repeat work). A step must not contain transaction control. After a step returns successfully, the runner checks whether SQLite reports the connection in autocommit mode and returns `Error::TransactionEnded` if so. A replacement transaction still open at that check is not detected. The runner neither commits nor writes `user_version` after that error, but changes SQLite had already committed stay, including schema and row changes and a `user_version` the step set itself. If the version did not move, the next open runs the step again over those changes; if the step moved it to a version this build's list reaches, the next open goes on from that value. A saved version newer than the available migrations is refused on the next open with `Error::Incompatible`, before any step runs |
| A database newer than the binary | Refused for reads and writes. A writer's opening checks run in this order. The version checks in steps (1) to (3) run before any explicit `BEGIN IMMEDIATE` write transaction and hold no such transaction's write lock; step (4)'s runs inside its step's `BEGIN IMMEDIATE`. Before that transaction a version read can still trigger SQLite's own recovery (WAL or index recovery, or rollback playback on the read-write path) and SQLite's transient recovery locks. (1) For an existing file, including one with a `-journal` beside it, a reader first probes the version before the read-write open, so a newer store is refused without WAL recovery by a read-write connection; the probe is attempted first and is never skipped merely because a `-journal` is present. Only when it fails with `SQLITE_READONLY_ROLLBACK` (a read-only reader cannot play a rollback journal back) does the writer use the read-write recovery path, which plays the journal back to the store's last commit, and step (2) covers the version then. A file missing when the call inspects it gets no probe: `Db::write` and `Db::open_writer` may then create it empty (`0600`), qualified by the race — if another opener creates it first or wins the create, `create_if_missing` takes that other opener's inspected file as existing instead of failing — while `Db::checkpoint_truncate` returns `Error::Missing` and creates nothing. (2) The new read-write connection rechecks the version before the switch to WAL, for every file, in case a newer build migrated it since the probe. (3) The migration runner reads the version before it decides whether a step is pending, before any `BEGIN IMMEDIATE`, so an open with nothing pending still makes this read, and reads again after a checkpoint barrier's busy result. (4) Each pending step runs in its own `BEGIN IMMEDIATE`, which reads the version under the write lock: a version past this build's steps is refused, and a step another connection already applied is skipped (with nothing pending, opening takes no such transaction). `Db::write` runs those checks, then rechecks under its write lock before its callback. An owned `Writer` from `Db::open_writer` is checked only while it opens: its caller begins each later write with `BEGIN IMMEDIATE`, reads `PRAGMA user_version` under that lock and stops if it differs from `Writer::version()`, because a newer build may have migrated while the call waited for the lock. `Db::checkpoint_truncate` runs the opening checks on an existing file only (it opens an existing writer, running any pending steps with their checks, then checkpoints outside any transaction), and adds no version check of its own; `Writer::checkpoint_truncate` adds none either. The refusal writes no database content and leaves the main file and any existing `-wal` data alone, unless a crash left a rollback journal, which SQLite first plays back to the store's own last commit; though in a writable directory SQLite may rebuild the `-shm`, its index, and may create a missing `-wal`, empty and owner-only, before a version check refuses; a refused connection that closes last may still checkpoint committed WAL pages into the main file, which changes neither content nor version |
| Statements | The crate's own use `prepare_cached` |
| `secure_delete` | Off unless `Db::secure_delete(true)`: for a project that promises to forget deleted text; pair with `checkpoint_truncate` (or `Step::checkpoint_truncate_before`) to clear deleted pages from the persisted `-wal` |

Conventions the example shows, with no code here: `STRICT` tables, RFC 3339 UTC text
timestamps, JSON in text columns with a `json_valid` check.

## After a crash or damage

- **A crash in rollback mode**, which the switch of a new database to WAL is for a moment, leaves
  a `-journal` that has to be played back. A reader cannot do that and is refused; the next write
  does it and goes on.
- **A log with content beside an empty database file** is `Error::Corrupt` for every call, and
  nothing is changed. Restore the file, or delete all its files to start over.
- **A log with content and no database file** is a database that was deleted: a read answers
  `Error::Missing`, and the next `Db::write` or `Db::open_writer` creates a new database and drops
  the old log with what was in it.
- **A log that does not match its index** makes `read_strict` and `read_snapshot` answer
  `Error::WalUnavailable` after about 10 seconds: SQLite retries on a schedule of its own, outside
  the lock wait. An ordinary read or write repairs it.
- **`Db::check` is SQLite's `quick_check`.** It reads every table and does not compare an index
  with its table; run `PRAGMA integrity_check` through a reader for that. It is not run on open,
  because it reads the whole file.

## Checkpointed snapshots

Use `Db::read_snapshot` for a read-only command that must also work after a
checkpoint and removal of one or both sidecars. The reader checks private
files, refuses a rollback journal and checks the schema in the same transaction
as the rows. It never marks the source immutable.

With both sidecars present, a shared SQLite main-file lock prevents last-close
deletion during the handoff to `read_strict`. Its WAL visibility and same-process
shared-index restrictions still apply. With missing sidecars, the database
must be a file this process can write, for an exclusive SQLite lock; otherwise the
call is refused with `Error::ReadOnly`. Read such a file with `Db::read`, which may
create the sidecars, or make it writable; `Db::read_strict` refuses it too. While holding it, the reader
rechecks the files, refuses a nonempty WAL with `Error::WalUnavailable` and
copies the checkpointed image into memory. Only that private image has its
WAL header translated for SQLite deserialization. The lock is released before
returning. Later commits do not change this reader's rows.

Allow one database image of memory, with no limit of the crate's own, and a
pause for the copy. Lock contention
is bounded by `lock_wait`. Use `read_strict` if the command must never request
a writable file handle or copy the database.

## Errors

`cw_sqlite::Error` has `kind() -> cw_base::Kind` and no code: the unit that wraps it names
its own. Busy or locked is `Locked` (`Kind::Busy`); not-a-database or damaged is `Corrupt`;
a newer schema is `Incompatible`, and a newer version the preflight cannot show visible yet is `Unsettled`, of the same kind; the rest keep the action, the path and SQLite's error.
Three name a condition the crate found itself, so no SQLite error is behind them: `ReadOnly`, a file
this process may not write where the call needs to; `RollbackJournal`, another tool's `-journal` beside
the database (both `Kind::Refused`); and `TransactionEnded`, a callback or step that returned
successfully while SQLite reported the connection in autocommit mode, so no transaction was open
at the check (`Kind::Internal`). A replacement transaction still open at that check is not detected,
so this error is bypassed; the later commit on the normal path, for a `Db::write` callback or a
migration step alike, can itself fail in SQLite and be returned instead as `Locked`, `Corrupt` or
`Sqlite` (for example, a deferred foreign-key violation accepted while the replacement was open and
rejected at `COMMIT`). When this error is returned, it does not say what became of the changes:
what SQLite had already committed stays. Read the database to find out.
`Locked` names no holder: SQLite's locks record no owner, and recording one would be a write
by every connection, readers included.
`Error::sqlite(action, path, e)` classifies a project's own statement failures the same way.
The enum is not `#[non_exhaustive]`, so a new variant breaks a match that names them all; its
variants with named fields are, so match those with `..`.

## Testing

The `test-support` feature adds `test_support::temp_db`, a database in a temporary root
created `0700`, and `test_support::stage`, which creates a database at an older schema
version so a test can exercise the later steps alone.

## Left out

A reader pool, savepoint helpers (callers that need savepoints can open a `Writer` and manage
them on its `Connection`), a backup before migrating, and per-feature migration ledgers.

Compared with `rusqlite` used directly, `rusqlite_migration`, `refinery` and SQLite's own
advice, these are left out on purpose:

- A checksum, name or date per applied step. A step is known by its place in the list, so never
  edit or reorder one that shipped.
- Steps down, a target version, and one transaction for the whole list. Each step is whole, and
  the next open goes on where the last one stopped.
- `PRAGMA foreign_key_check` after a `foreign_keys_off` step. The step runs it itself.
- An `application_id`. The path is the program's own.
- Limits on SQL, an authorizer, and turning off triggers and views. The SQL and the schema are
  the program's own; set them on a `Writer` or a `Reader` where they are not.

SQLite does not support WAL on a network file system, so keep the database on a local disk.
Memory-mapped reads are off, as the bundled SQLite has them.

The re-exported `rusqlite` has its `serialize` feature on, for `read_snapshot`. Do not call
`deserialize` on a `Writer`: it replaces the database behind the checks made at the open.

## Platforms

Unix and Windows. On Windows the owner and mode checks are skipped; a symbolic link at the
database or a sidecar is still refused. Whether a directory can be written is read there from
its read-only attribute, which does not show what its access list allows.

## Example

```sh
cargo run -p cw-sqlite --example note_store
```

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-sqlite tempfile
```

## Moving from 0.2

The variants of `Error` with named fields may gain a field in a compatible release, so they are
`#[non_exhaustive]` now.

- **You name the fields in a pattern.** Add `..`. The compiler points at each place.
- **You build one yourself.** That no longer compiles. For a failed statement use `Error::sqlite`,
  which makes `Locked`, `Corrupt` or `Sqlite`. Give your own error a variant for anything else.
- **A test builds a rare one** to check the code your program gives it. It cannot any more. Bring
  the situation about with a real file, or move your code table into a function that the compiler
  checks for completeness, and test the cases you can reach.

Three conditions have a case of their own. A match that names every case needs an arm for each.

| Condition | Was | Is |
|---|---|---|
| Another tool's `-journal` beside the database, from `preflight` or `read_snapshot` | `NotWal` | `RollbackJournal` |
| A file this process may not write, from a writer or `read_snapshot` | `Sqlite` | `ReadOnly` |
| A callback or migration step that returned successfully in autocommit mode, with no transaction open | `Sqlite` or `Migration` | `TransactionEnded` |

- **You looked for these through SQLite's codes.** Match the case instead. A writer can return
  `ReadOnly` while both sidecars are still usable; `Db::read_strict` can read that database
  without writing the main file. If `read_snapshot` returned `ReadOnly` because a sidecar is
  missing, `read_strict` refuses it too. `Db::read` may create the missing `-wal` or `-shm`.
- **You give each case a code that users see.** A store with a `-journal` beside it had the code you
  gave `NotWal`. Say in your own notes that it changes, or give both cases the same code.

`Db::read_strict` can answer `Error::Corrupt` for damage visible in its header/schema probe when
`-wal` or `-shm` is missing. It previously answered `WalUnavailable`. The probe is limited as
described under Strict readers; `WalUnavailable` does not certify the remaining pages.

## Moving from 0.1

Code compiles as before, but some SQL that ran with 0.1 now fails, and a `-journal` file is now
checked. Look at these:

- **Your schema.** A view, trigger, constraint, generated column or index that calls your own SQL
  function or a virtual table not marked harmless (a `pragma_` table among them) fails with
  "unsafe use of". Register the function with `SQLITE_INNOCUOUS`, or call it directly in a query.
- **SQL that changes the file's structure.** Setting `writable_schema` or `schema_version`,
  `journal_mode = OFF` and writing the shadow tables of a virtual table such as FTS5 are refused
  or ignored.
- **A `-journal` beside the database** is refused when it is a link, another user's file or has a
  group or other permission bit. Give it the database's mode, `0600`.

To allow the first two again, set the options on the connection, or on a migration step's
transaction:

```rust,ignore
use cw_sqlite::rusqlite::config::DbConfig;

writer.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, true)?;
writer.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, false)?;
```

## License

MIT.
