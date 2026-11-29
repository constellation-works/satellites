---
title: SQLite schema preflight — Design
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Draft
feature: sqlite-schema-preflight
doc_role: design
summary: How Db::schema_version reads a schema version through read-only descriptors alone, how it rules out a stale answer, what a caller does with each result, and the choice a program has before an audit line.
---

# SQLite schema preflight — Design

Proposed, not approved, not built. This document describes one addition to `cw-sqlite`. The reasons are in the [overview](1_overview.md).

*Changed after review: the first draft read through a SQLite connection on the write-ahead log when both `-wal` and `-shm` existed. That connection can create a `-wal` when another tool removes it at the wrong moment, and can update read marks in the `-shm` when a writer of the same process mapped it first. Section 2 replaces it with a path that holds no writable descriptor. Section 6 now states the audit gap as a choice.*

## 1. The call

```rust
impl Db {
    pub fn schema_version(&self) -> Result<Option<u32>>;
}
```

It returns the database's `PRAGMA user_version`, or `None` when nothing has been written to the database. It uses the `Db`'s lock wait as its one deadline, and holds nothing when it returns.

**It cannot write.** The call does three kinds of thing, and none can create or change a file:

- It looks at names without opening them.
- It opens the main file through SQLite with `immutable=1`. SQLite then opens that one file read-only, takes no lock, and opens neither the `-wal` nor the `-shm`.
- It opens the `-wal` itself, read-only.

It never opens the `-shm` and never opens a SQLite connection on the write-ahead log. Those are the two things through which a reader can write: SQLite creates a missing `-wal` when it opens one, and a reader updates read marks in a `-shm` that is mapped writable.

## 2. Where the version is

`user_version` is stored in the database's first page. The newest committed copy of that page is in one of two places:

- a frame of the `-wal`, when a transaction that changed the first page has committed since the log was last restarted;
- the main file, otherwise.

So the call needs the last committed first-page frame of the `-wal`, and the main file's first page when there is none.

**The frame walk.** The crate reads the `-wal` from its start and accepts exactly the frames SQLite's own recovery accepts:

- The log's header must carry a known magic number and a header checksum that matches. A log that fails either holds no frames, as SQLite treats it.
- A frame is valid when its salts equal the header's and its checksum continues the running checksum of everything before it. The walk stops at the first frame that is not.
- A first-page frame counts once the walk reaches the commit frame of its transaction. Frames after the last commit frame belong to an unfinished transaction and are ignored.

A `-wal` that is absent, empty or shorter than its header holds no frames. The walk reads with a fixed buffer. Its cost grows with the log, which is about 4 MB at SQLite's default checkpoint threshold with 4 KiB pages.

**The main file.** Opened through SQLite with `immutable=1`, read for `user_version`, and closed. When the version is 0, the same connection says whether the schema holds anything.

**The `-shm` plays no part.** Whether it exists, is stale or is mapped by another connection changes nothing. A store with a full log and no `-shm` is answered like any other.

## 3. No stale answer

The call brackets its reads between two looks.

1. Look: the `-journal` by name, the main file's identity, size and modification time, the `-wal`'s identity, and the `-wal`'s header bytes.
2. Read the main file's version.
3. Walk the `-wal`.
4. Look again.

The answer stands when the two looks agree on the `-wal`'s identity and header. When the `-wal` held no frames at both looks, they must also agree on the main file's identity, size and modification time. Otherwise the call starts again, until the deadline.

Why that is enough:

- **Frames only accumulate.** Within one run of the log, between two restarts, committed frames are never changed, and every later commit appends. A restart writes a new header with new salts. So an unchanged header means the walk read one run, and the last committed first-page frame it found is the newest that existed when it finished.
- **A checkpoint cannot disturb the main-file read.** A checkpoint copies only pages that have a frame in the log. When the walk, which runs after the main-file read, finds no committed first-page frame in the run, no checkpoint of that run wrote the first page, so the read saw a whole page.
- **A writer that arrives mid-call is seen.** It creates or restarts the log, which changes the header or the identity, and the call starts again. A commit that only appends after the walk happened after the observation.
- **A log with no frames.** SQLite empties or removes the `-wal` only after a checkpoint has copied every frame into the main file. So with no frames at the first look, every transaction committed before it is in the main file. A whole write cycle by another tool between the looks changes the main file, which is why the looks compare it in this case.
- **Versions only rise.** A migration never lowers `user_version`. An answer of "newer than this build" is final however a later writer races it.

**The rollback journal.** All of this holds for a WAL database. A `-journal` beside the database means a transaction in rollback-journal mode may be unfinished, and the main file may hold its pages. The crate's writers switch to WAL before any migration, so a `-journal` is another tool's work, and the call refuses it.

## 4. Locks and the same process

- The call takes no SQLite lock and maps no index, so it never makes a writer wait and never makes the `-shm` read-only for a writer of its own process. Neither limit of `Db::read_strict` applies to it.
- The main file is opened only through SQLite. On POSIX, closing any descriptor of a file drops every lock the process holds on it, and SQLite defers its own closes for that reason.
- The `-wal` is opened directly. SQLite holds its locks on the database and the `-shm`, never on the `-wal`, so closing that descriptor drops nothing.

## 5. What a caller gets

| The store | Result | What a caller that is about to write does |
| --- | --- | --- |
| Absent: no file, a file with no bytes, or version 0 with no table, index, view or trigger | `Ok(None)` | Goes on. Its writer creates the store |
| Compatible: a version this build has a step for | `Ok(Some(version))` | Goes on |
| Newer: a version past this build's last step | `Error::Incompatible`, naming the version found and the one supported | Stops, having written nothing |
| Corrupt: the main file is not a SQLite database, or damaged where the call reads | `Error::Corrupt` | Stops |
| A file refused by `cw-fs`: a link, another user's, open to group or other | `Error::File` | Stops |
| Indeterminate: a `-journal` exists | `Error::NotWal` | Stops |
| Indeterminate: the `-wal` is in a log format version the crate does not know, which SQLite also refuses | `Error::WalUnavailable` | Stops |
| Indeterminate: the files kept changing, or the walk was not finished, at the deadline | `Error::Locked` | Stops. A retry can succeed |

The rule for a caller is one line: go on only after `Ok`. Every error means the version was not shown to be compatible, and the caller fails closed.

The sidecar cases:

| Missing | Result |
| --- | --- |
| `-wal` | The main file's version |
| `-shm`, with an empty `-wal` | The main file's version |
| `-shm`, with a version committed only to the `-wal` | That version, from the frame walk |
| both | The main file's version |

No new error variant is added. `Error::WalUnavailable` keeps its fields and its kind, and its documentation and message cover this call's one use of it.

## 6. Use before an audit line

The observed fault is a refused command that still wrote to the audit log of a newer store. A program built on `cw-app` repairs it in two steps.

1. Its store layer gains a preflight that calls `Db::schema_version` and runs the program's own format checks that read without writing. Only the module that already names `cw-sqlite` calls it.
2. Where the program hands a command to `cw_app::exec`, it runs that preflight first for every command that declares an audit, single or itemized. On an error it returns that error and does not call `exec`. No started line is appended, no failure line is appended, and no audit lock file is created.

A read-only command is not preflighted. It appends nothing.

**When the caller fails closed.** Always, on any error from the preflight. An indeterminate result is a refusal, never a reason to try the write and see.

**The gap this leaves, and the choice.** The preflight ends before the started line is appended, and nothing is held between them. A newer build can migrate the store in that interval. Then the started line is appended, the writer's own check under the write lock refuses the command, and the outcome line records the refusal: two lines, in the kit's audit format, in the log of a store that became newer in between. The store itself is not written.

The operator chooses one of two contracts:

- **Narrow the promise.** A refused command leaves the store and the audit log untouched when the store was newer before the command began. A store that becomes newer during the command may gain the two lines. This design is then complete.
- **Coordinate through admission.** The program takes the store's write lock before the started line and holds it through the command, as an itemized command already holds it when it admits its items. That closes the gap. It changes the order `cw-app` gives every program, and it needs its own design. This call is still the first step of it: the version is read with it before the writer opens, so that no file is created beside a newer store.

The recommendation is the first ([decisions](4_decisions.md)).

## 7. What does not change

- `Db::read_strict` still refuses a missing `-wal` or `-shm` and never reads the main file alone. It returns a `Reader` that a caller queries for as long as it likes, and the two looks of section 3 cover one short read, not a reader's life.
- `Db::read`, `Db::write` and `Db::open_writer` are untouched, the writer's read of the version before its read-write open included.
- The on-disk format is untouched.
- The API change is additive. The crate's version is the operator's to bump.

## 8. Tests

In `crates/cw-sqlite/tests/schema_version.rs`, through the public API. "Nothing changed" means the directory holds the same names, and every file, the `-shm` included, has the same bytes, size and modification time, as before the call. Every case that returns a version also compares it with the version a real SQLite connection reads from a copy of the files.

| Case | Shows |
| --- | --- |
| A version bump committed only to the `-wal`, with the `-shm` present and with it removed | The new version both times, never the main file's older one; no `-shm` created; nothing changed |
| A bump checkpointed into the main file with the log not yet restarted; the log restarted by the next write, with older frames left behind it; a bump after the restart | The current version each time |
| A transaction that changed the version and has not committed | The last committed version |
| A last frame cut short, and a frame with a wrong checksum | The version of the last whole commit before it |
| `-wal` missing; `-shm` missing with an empty `-wal`; both missing | The main file's version, no file created, nothing changed |
| A newer version, in the main file and only in the `-wal` | `Error::Incompatible` with the version found, and nothing changed |
| No file; a file with no bytes; version 0 holding nothing | `Ok(None)`, and nothing created |
| A file that is not a database | `Error::Corrupt`, and nothing changed |
| A `-journal` beside the database | `Error::NotWal`, and nothing changed |
| **Cannot write:** the directory and every file made read-only to the process, for each state above | The same answers. The call needs no write access anywhere |
| **The removal race:** a child process opens, commits a higher version and closes with a plain connection, so that it removes both sidecars, a bounded number of times, while the parent calls | Every answer is a version the child committed, the answers never fall, and after the child's last close no `-wal` and no `-shm` exists |
| **A writer first in the same process:** a writer of this process holds the database open, with the `-shm` mapped writable, during the call | The `-shm`'s bytes are unchanged by the call, and the writer's next write succeeds |
| A writer in another process holds the database open with uncheckpointed commits | The writer's committed version |
| `Db::read_strict` with a file missing | Still `Error::WalUnavailable`: the existing strict tests pass unchanged |

In the adopting program, at its command surface:

| Case | Shows |
| --- | --- |
| A mutating command against a newer store that has a compatible audit log | The newer-store error, the audit log's bytes unchanged, no audit lock file, the same names in the data directory |
| The same with no audit log | No audit log and no lock file created |
| A mutating command against a valid store with both files missing | The command succeeds |

## 9. Limits

- **The crate reads the log's format.** The frame walk follows SQLite's documented write-ahead log format, version 3007000, unchanged since SQLite introduced the log. A log in another version is refused. The tests hold the walk to SQLite's own answer.
- **A log with no frames, and another tool.** A full write by another tool that ends inside the filesystem's timestamp granularity, leaves the same names and tears the one read of the first page would not be seen by the two looks. The crate's own writers cannot produce it, since they keep the `-wal`.
- **The answer is a moment.** The call says what the version was at one moment during the call. It reserves nothing.
