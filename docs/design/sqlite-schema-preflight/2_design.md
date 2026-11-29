---
title: SQLite schema preflight — Design
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Draft
feature: sqlite-schema-preflight
doc_role: design
summary: How Db::schema_version reads a schema version with no file created or changed, when the main file may answer alone, what a caller does with each result, and how a program uses it before an audit line.
---

# SQLite schema preflight — Design

Proposed, not approved, not built. This document describes one addition to `cw-sqlite`. The reasons are in the [overview](1_overview.md).

## 1. The call

```rust
impl Db {
    pub fn schema_version(&self) -> Result<Option<u32>>;
}
```

It returns the database's `PRAGMA user_version`, or `None` when nothing has been written to the database. It creates no file and changes no file's bytes, size or modification time, whatever it returns. It uses the `Db`'s lock wait as its one deadline. It holds no connection when it returns.

## 2. Which files answer

The call first inspects the database and its `-wal` and `-shm` through `cw-fs`, as every open does, and looks at four names without opening them: the database, its `-wal`, its `-shm` and its `-journal`.

| What is beside the database | How the version is read |
| --- | --- |
| The database is absent or has no bytes | Not read. The answer is `None` |
| A `-journal` exists | Not read. Refused (section 5) |
| `-wal` and `-shm` both exist | Through SQLite with the index opened read-only, exactly as `Db::read_strict` reads. If SQLite cannot use the files as they are and the `-wal` is empty, the main file answers instead |
| Either file is absent, and the `-wal` is absent or empty | The main file answers (section 3) |
| The `-shm` is absent and the `-wal` has content | Not read. Refused (section 5) |

## 3. The main-file answer

The main file is opened through SQLite with `immutable=1`. SQLite then takes no lock, opens no `-wal` and no `-shm`, and creates nothing. The call reads `user_version`, closes the connection, and looks at the names again.

**Why the read is not stale.** In WAL mode a commit is a set of frames appended to the `-wal`, and SQLite removes or empties the `-wal` only after a checkpoint has copied every frame into the main file. So when the `-wal` is absent or empty at the first look, every transaction committed before that look is in the main file. A read made after the look sees all of them.

**A writer or a checkpoint that races the read.** A writer that opens after the first look creates the `-wal`, and a checkpoint rewrites the main file. Either one changes what the second look sees. The call compares the two looks:

- the database's identity, size and modification time;
- whether the `-wal`, the `-shm` and the `-journal` exist, and the `-wal`'s size.

When the looks are equal, the version is returned. When they differ, the call starts again from section 2. A writer that is still open then has both files in place, and SQLite answers with a real snapshot. A database that keeps changing until the deadline is refused as busy.

**Versions only rise.** A migration never lowers `user_version`. An answer of "newer than this build" is therefore final however a later writer races it. An answer of "compatible" can only be overtaken by a newer build migrating after the call returned, which section 6 covers.

**The rollback journal.** The argument above holds for a WAL database. A `-journal` beside the database means a transaction in rollback-journal mode may be unfinished, and the main file may hold its pages. The crate's writers switch to WAL before any migration, so a `-journal` is the work of another tool. The call refuses it.

## 4. Reading through SQLite

When both files exist the call does what `Db::read_strict` does: the `-shm` is opened read-only (`readonly_shm=1`), the version is read inside one read transaction, and the connection is closed. This reads the versions committed to the `-wal`, also by a writer in another process, and changes no file.

Two limits come with it, both already documented for `read_strict`:

- **Same process.** SQLite maps the `-shm` once per process. While the call's connection is open, a writer that another thread of the same process opens finds the index read-only and its write fails with `SQLITE_READONLY`, changing nothing. The call closes its connection before it returns, so a writer opened afterwards is not affected.
- **Files removed under it.** If the last other connection removes the `-wal` and `-shm` between the look and SQLite's open, SQLite may create them.

## 5. What a caller gets

| The store | Result | What a caller that is about to write does |
| --- | --- | --- |
| Absent: no file, a file with no bytes, or version 0 with no table, index, view or trigger | `Ok(None)` | Goes on. Its writer creates the store |
| Compatible: a version this build has a step for | `Ok(Some(version))` | Goes on |
| Newer: a version past this build's last step | `Error::Incompatible`, naming the version found and the one supported | Stops, having written nothing |
| Corrupt: not a SQLite database, or damaged where the call reads | `Error::Corrupt` | Stops |
| A file refused by `cw-fs`: a link, another user's, open to group or other | `Error::File` | Stops |
| Indeterminate: the `-wal` has content and the `-shm` is absent, or both exist and SQLite cannot use them read-only while the `-wal` has content | `Error::WalUnavailable`, naming the missing files or carrying SQLite's error | Stops. The message says an ordinary read or write rebuilds the files |
| Indeterminate: a `-journal` exists | `Error::NotWal` | Stops |
| Indeterminate: the files kept changing until the deadline | `Error::Locked` | Stops. A retry can succeed |

The rule for a caller is one line: go on only after `Ok`. Every error means the version was not shown to be compatible, and the caller fails closed.

The three sidecar cases the call answers:

| Missing | `-wal` content | Result |
| --- | --- | --- |
| `-wal` | none | The main file answers |
| `-shm` | none (`-wal` empty) | The main file answers |
| `-shm` | some | `Error::WalUnavailable` |
| both | none | The main file answers |

No new error variant is added. `Error::WalUnavailable` keeps its fields and its kind, and its documentation names this call beside `read_strict`.

## 6. Use before an audit line

The observed fault is a refused command that still wrote to the audit log of a newer store. A program built on `cw-app` repairs it in two steps.

1. Its store layer gains a preflight that calls `Db::schema_version` and runs the program's own format checks that read without writing. Only the module that already names `cw-sqlite` calls it.
2. Where the program hands a command to `cw_app::exec`, it runs that preflight first for every command that declares an audit, single or itemized. On an error it returns that error and does not call `exec`. No started line is appended, no failure line is appended, and no audit lock file is created.

A read-only command is not preflighted. It appends nothing.

**What is held through admission: nothing.** The preflight ends before the started line is appended, and no lock spans the two. A newer build can therefore migrate the store in between. When that happens the started line is appended, the writer's own check under the write lock refuses the command, and the outcome line records the refusal. The audit log's own guard still refuses to append under its lock when the newest line is in a newer audit format.

Closing that gap needs a lock the newer build's migration also takes, held from the check until the line is appended. The only such lock is SQLite's write lock. Taking it needs the writer's open, which creates the missing `-wal` and `-shm` beside a store that may be newer, and holding it across the started line changes the order `cw-app` gives every program. The design leaves the gap open and states it ([decisions](4_decisions.md)).

**When the caller fails closed.** Always, on any error from the preflight. In particular an indeterminate result is a refusal, never a reason to try the write and see.

## 7. What does not change

- `Db::read_strict` still refuses a missing `-wal` or `-shm` and never reads the main file alone. It returns a `Reader` that a caller queries for as long as it likes, and the two looks of section 3 cover one short read, not a reader's life.
- `Db::read`, `Db::write` and `Db::open_writer` are untouched, the writer's read of the version before its read-write open included.
- The on-disk format is untouched.
- The API change is additive. The crate's version is the operator's to bump.

## 8. Tests

In `crates/cw-sqlite/tests/schema_version.rs`, through the public API. "Nothing changed" means the directory holds the same names, and every file has the same bytes, size and modification time, as before the call.

| Case | Shows |
| --- | --- |
| Both files present, version in the main file | The version, and nothing changed |
| Both files present, a version bump committed only to the `-wal` | The new version, never the main file's older one, and nothing changed |
| `-wal` missing; `-shm` missing with an empty `-wal`; both missing | The version each time, no file created, nothing changed |
| `-shm` missing with a version bump only in the `-wal` | `Error::WalUnavailable` naming the `-shm`, no file created, and never the older version |
| A newer version, with both files and with neither | `Error::Incompatible` with the version found, and nothing changed |
| No file; a file with no bytes; version 0 holding nothing | `Ok(None)`, and nothing created |
| A file that is not a database | `Error::Corrupt`, and nothing changed |
| A `-journal` beside the database | `Error::NotWal`, and nothing changed |
| A writer in another process holds the database open with uncheckpointed commits | The writer's committed version |
| A child process that opens, commits a higher version and closes with a plain connection, a bounded number of times, while the parent calls | Every answer is a version the child committed, and the answers never fall |
| A writer in the same process after the call returned | The write succeeds |
| `Db::read_strict` with a file missing | Still `Error::WalUnavailable`: the existing strict tests pass unchanged |

In the adopting program, at its command surface:

| Case | Shows |
| --- | --- |
| A mutating command against a newer store that has a compatible audit log | The newer-store error, the audit log's bytes unchanged, no audit lock file, the same names in the data directory |
| The same with no audit log | No audit log and no lock file created |
| A mutating command against a valid store with both files missing | The command succeeds |

## 9. Limits

- A full write by another tool that ends inside the timestamp granularity of the filesystem, leaves the same names behind and tears the one read of the first page would not be seen by the two looks. The crate's own writers cannot produce it, since they keep the `-wal`.
- The call says what the version was at one moment during the call. It reserves nothing.
