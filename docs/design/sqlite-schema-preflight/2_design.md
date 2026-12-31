---
title: SQLite schema preflight — Design
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-30
status: Accepted
feature: sqlite-schema-preflight
doc_role: design
summary: How Db::preflight decides through read-only descriptors alone whether a database is newer than this build, the two bounds it works with, what a caller does with each result, and the choice a program has before an audit line.
---

# SQLite schema preflight — Design

The operator approved this design on 2026-11-30, and it is built as written; the [decisions](4_decisions.md) record how three test states are made. This document describes one addition to `cw-sqlite`. The reasons are in the [overview](1_overview.md).

*Changed after three reviews. The first draft read through a SQLite connection on the write-ahead log, which can create a `-wal` and can update read marks in the `-shm`; section 1 replaces it with a path that holds no writable descriptor. The second draft reported the version in the log's last commit frame, which SQLite writes before it makes the commit visible to readers; sections 2 and 3 replace the single version with two bounds, and the call no longer returns a number. A third review found that one transaction can end in several commit frames, and section 3 groups them. Section 7 states the audit gap and the contract the operator chose.*

## 1. The call

```rust
impl Db {
    pub fn preflight(&self) -> Result<()>;
}
```

`Ok` means that no reader of the database, now or after a recovery, sees a schema version this build has no step for. A database that does not exist yet is `Ok`. It uses the `Db`'s lock wait as its one deadline, and holds nothing when it returns.

**It cannot write.** The call does three kinds of thing, and none can create or change a file:

- It looks at names without opening them.
- It opens the main file through SQLite with `immutable=1`. SQLite then opens that one file read-only, takes no lock, and opens neither the `-wal` nor the `-shm`.
- It opens the `-wal` itself, read-only.

It never opens the `-shm` and never opens a SQLite connection on the write-ahead log. Those are the two things through which a reader can write: SQLite creates a missing `-wal` when it opens one, and a reader updates read marks in a `-shm` that is mapped writable.

**It returns no version.** The bytes cannot always show one version (section 3). A caller that needs the number opens a reader.

## 2. What the files show

`user_version` is stored in the database's first page. Committed copies of that page are in the main file and in frames of the `-wal`.

**The frame walk.** The crate reads the `-wal` from its start and accepts exactly the frames SQLite's own recovery accepts:

- The log's header must carry a known magic number and a header checksum that matches. A log that fails either holds no frames, as SQLite treats it.
- A frame is valid when its salts equal the header's and its checksum continues the running checksum of everything before it. The walk stops at the first frame that is not.
- A transaction counts once the walk reaches its commit frame. Frames after the last commit frame belong to an unfinished transaction and are ignored.

A `-wal` that is absent, empty or shorter than its header holds no frames. The walk reads with a fixed buffer. Its cost grows with the log, which is about 4 MB at SQLite's default checkpoint threshold with 4 KiB pages.

**The main file.** Opened through SQLite with `immutable=1`, read for `user_version`, and closed.

**The `-shm` plays no part.** Whether it exists, is stale or is mapped by another connection changes nothing.

## 3. The two bounds

**What a walk cannot see.** A writer appends a transaction's frames, the commit frame last, then syncs the log, and only then records the new end of the log in the `-shm`, which is what makes the commit visible to readers. A writer that is still syncing, or whose sync failed, or that died there, leaves a whole, checksum-valid commit frame that no reader sees. If the connections then end without a clean close, as after a crash, the next connection's recovery walks the log as the crate does and can accept it. If instead another writer commits first, it starts at the recorded end and overwrites it.

**How much can be unseen.** Every writer starts at the recorded end and holds the write lock while it appends. So whatever valid frames lie past the recorded end were written by one transaction: the last one in the log. Every transaction before the last is visible.

**One transaction can carry several commit frames.** On storage that does not promise power-safe overwrite, SQLite pads a synced commit to a sector boundary by writing the transaction's commit frame again, as many times as it takes, before it records the new end. Each copy is itself a commit frame. So a commit frame does not always end a transaction, and the walk groups them:

- A *repeat* is a commit frame whose page number, database size and page bytes equal those of the frame just before it, itself a commit frame. That is exactly what the padding writes.
- A repeat belongs to the transaction it repeats. The log's *final transaction* is the last commit frame that is not a repeat, with the frames of its transaction before it and every repeat after it.

The grouping can err in one direction only. A real transaction that rewrites one page with the very bytes the previous commit frame holds is taken for a repeat and joined to the transaction before it. That lowers the low bound, which can turn a newer result into an unsettled one and never the reverse.

From that the call takes two versions:

| Bound | What it is | How it is found |
| --- | --- | --- |
| **Low** | The lowest version a reader can see now | The higher of the main file's version and the last committed first-page frame *before* the log's final transaction, repeats counted with it |
| **High** | The highest version a reader can see, now or after recovery | The last committed first-page frame in the whole log, or the low bound when the log has none |

The version a reader sees now is between the two. They are equal unless the log's final transaction changed the version and no checkpoint has copied it to the main file yet. A checkpoint copies only visible frames, which is why the main file raises the low bound.

**The decision,** with *supported* being this build's last step:

| Bounds | Result |
| --- | --- |
| High is supported | `Ok`. No reader sees a newer version, whichever way the final transaction goes |
| Low is past supported | `Error::Incompatible`, with the low bound as the version found. Every reader sees a newer version |
| Low is supported and high is past it | `Error::Unsettled`. A migration to a newer version is in the log, and the files do not show whether readers see it yet |

**What unsettled covers, and how long it lasts.** The files look the same in three situations:

- **The migration is visible and nothing was committed after it.** This is the usual one. Readers already see the newer version, so the store is newer. The result stays unsettled until any later transaction commits or a checkpoint runs, and then becomes `Error::Incompatible`.
- **The newer build is still syncing its commit.** Readers see the older version for the length of one sync.
- **The newer build's sync failed, or it died there.** Readers see the older version until the frame is settled one way or the other. A writer that commits overwrites it. After the connections end uncleanly, as in a crash, the next connection's recovery can accept it, which makes the store newer for every reader. After a clean last close it can be discarded instead, with the log or at the next write. A new connection does not by itself guarantee a recovery. It stays unsettled for as long as none of these has happened.

In all three a newer build has written a migration into this store's log, so a build that does not know that version stops. The call does not wait, because waiting changes none of them.

**The message says the outcome is uncertain.** `Error::Unsettled` does not say the store is too new. It says that a migration to the named version is written to the store's log, that it may not have taken effect yet, and that nothing was written. It names two more versions separately: the one this build supports, and the older one readers may still see.

## 4. No stale answer

The call brackets its reads between two looks.

1. Look: the `-journal` by name, the main file's identity, size and modification time, the `-wal`'s identity, and the `-wal`'s header bytes.
2. Read the main file's version.
3. Walk the `-wal`.
4. Look again.

The bounds stand when the two looks agree, and when the main file's version is not above the high bound. Otherwise the call starts again, until the deadline.

Why that is enough:

- **Frames only accumulate.** Within one run of the log, between two restarts, frames up to the recorded end are never changed. A restart writes a new header with new salts. So an unchanged header means the walk read one run.
- **`Ok` never rests on a torn read.** When the log holds a first-page frame, the high bound comes from the log, whose frames are checksummed. When it holds none, no checkpoint of this run writes the first page, so the main-file read saw a whole page.
- **A writer that arrives mid-call is seen.** It creates or restarts the log, which changes the header or the identity, and a checkpoint changes the main file. A commit that only appends after the walk happened after the observation.
- **A log with no frames.** SQLite empties or removes the `-wal` only after a checkpoint has copied every frame into the main file. So with no frames at the first look, every transaction committed before it is in the main file.
- **A half-copied main file is not damage.** A process that stops inside a checkpoint can leave a first page that names more pages than the file has, and SQLite calls that file damaged when it is asked about it alone. The log is only emptied after the last page is copied, so it still holds them all. When SQLite says so and the log has a committed first page, the bounds come from the log alone. A file that is no database is refused whatever the log holds.
- **Versions only rise.** A migration never lowers `user_version`, which is what makes the bounds an order.

**The rollback journal.** All of this holds for a WAL database. A `-journal` beside the database means a transaction in rollback-journal mode may be unfinished, and the main file may hold its pages. The crate's writers switch to WAL before any migration, so a `-journal` is another tool's work, and the call refuses it.

## 5. Locks and the same process

- The call takes no SQLite lock and maps no index, so it never makes a writer wait and never makes the `-shm` read-only for a writer of its own process. Neither limit of `Db::read_strict` applies to it.
- The main file is opened only through SQLite. On POSIX, closing any descriptor of a file drops every lock the process holds on it, and SQLite defers its own closes for that reason. The same rule is why the call does not read the recorded end from the `-shm`: SQLite holds its locks on that file.
- The `-wal` is opened directly. SQLite holds no lock on it, so closing that descriptor drops nothing.

## 6. What a caller gets

| The store | Result | What a caller that is about to write does |
| --- | --- | --- |
| Absent: no file, or a file with no bytes | `Ok` | Goes on. Its writer creates the store |
| Compatible: no reader sees a version past this build's last step, now or after recovery | `Ok` | Goes on |
| Newer: every reader sees a version past it | `Error::Incompatible`, naming the version found and the one supported | Stops, having written nothing |
| Unsettled: a newer version is committed to the log and may not be visible yet | `Error::Unsettled`, naming both bounds and the version supported | Stops. Its kind is the same as a newer store's |
| Corrupt: the main file is not a SQLite database, or damaged where the call reads and not completed by the log | `Error::Corrupt` | Stops |
| A file refused by `cw-fs`: a link, another user's, open to group or other | `Error::File` | Stops |
| A `-journal` exists | `Error::RollbackJournal` | Stops |
| The `-wal` is in a log format version the crate does not know, which SQLite also refuses | `Error::WalUnavailable` | Stops |
| The files kept changing, or the walk was not finished, at the deadline | `Error::Locked` | Stops. A retry can succeed |

The rule for a caller is one line: go on only after `Ok`. Every error means the store was not shown to be compatible, and the caller fails closed.

The sidecar cases:

| Missing | Decided from |
| --- | --- |
| `-wal` | The main file |
| `-shm`, with an empty `-wal` | The main file |
| `-shm`, with content in the `-wal` | The main file and the frame walk, as with the `-shm` present |
| both | The main file |

`Error::Unsettled` is the one new variant. Its kind is `Kind::Incompatible`: a store whose compatibility is in doubt is treated as incompatible, and a program that maps kinds to exit codes needs no new case. An adopter gives it the exit of a newer store and keeps the message's uncertainty, as the operator chose ([decisions](4_decisions.md)).

## 7. Use before an audit line

The observed fault is a refused command that still wrote to the audit log of a newer store. A program built on `cw-app` repairs it in two steps.

1. Its store layer gains a preflight that calls `Db::preflight` and runs the program's own format checks that read without writing. Only the module that already names `cw-sqlite` calls it.
2. Where the program hands a command to `cw_app::exec`, it runs that preflight first for every command that declares an audit, single or itemized. On an error it returns that error and does not call `exec`. No started line is appended, no failure line is appended, and no audit lock file is created.

A read-only command is not preflighted. It appends nothing.

**When the caller fails closed.** Always, on any error from the preflight. An unsettled result is a refusal, never a reason to try the write and see.

**The gap this leaves, and the choice.** The preflight ends before the started line is appended, and nothing is held between them. A newer build can migrate the store in that interval. Then the started line is appended. If the migration was committed before the command's writer opens, the writer's opening checks can refuse the command before it takes the write lock: an existing file's read-write connection is opened and checked `is_readonly` (`Error::ReadOnly`) before a reader probes it — still before that connection executes SQL or WAL recovery — and the connection then rechecks the version before the switch to WAL, and the migration runner reads it again before deciding whether a step is pending. If the newer version becomes visible only after the writer has opened, `Db::write`'s check under its write lock refuses the command instead. Either way the outcome line records the refusal: two lines, in the kit's audit format, in the log of a store that became newer in between. The store itself is not written.

There were two contracts to choose from, and the operator chose the first on 2026-11-30:

- **Narrow the promise (chosen).** A refused command leaves the store and the audit log untouched when the store was newer before the command began. A store that becomes newer during the command may gain the two lines. This design is then complete.
- **Coordinate through admission (not taken).** The program takes the store's write lock before the started line and holds it through the command, as an itemized command already holds it when it admits its items. That closes the gap. It changes the order `cw-app` gives every program, and it needs its own design.

The [decisions](4_decisions.md) hold the reasons.

## 8. What does not change

- `Db::read_strict` still refuses a missing `-wal` or `-shm` and never gives a row from the main file alone. Since ORB-41834 it probes the main file header and schema through SQLite and may report damage there as `Error::Corrupt`. A rollback journal suppresses the probe; with a nonempty WAL only not-a-database is reported corrupt. The probe does not inspect every table or index page, so `WalUnavailable` does not certify data pages; see the [decision](4_decisions.md#a-strict-read-may-say-that-the-main-file-is-damaged).
- `Db::read`, `Db::write` and `Db::open_writer` are untouched by the preflight, the writer's reader version probe — still before its read-write connection executes SQL or WAL recovery, and now after that connection's opening `is_readonly` check — included.
- The on-disk format is untouched.
- The crate's version is the operator's to bump.

## 9. Tests

In `crates/cw-sqlite/tests/preflight.rs`, through the public API. "Nothing changed" means the directory holds the same names, and every file, the `-shm` included, has the same bytes, size and modification time, as before the call. In the table, *compatible* and *newer* are versions at and past the build's last step.

**The commit and publish boundary.** The state "commit frame written, not yet visible" is built without touching SQLite's internals. A connection holds the database open, so the `-shm` stays live. The test copies the main file and the `-wal` to a twin, commits the version change on the twin, and appends the bytes the twin's log gained to the original's log. The frames chain from the same checksums, so they are valid in the original, and the original's `-shm` was never told. Each such case first asserts, with a real SQLite reader, that readers still see the old version.

| Case | Shows |
| --- | --- |
| A newer version's commit frame written, not visible; readers see a compatible version | `Error::Unsettled` naming both, and nothing changed |
| A compatible version's commit frame written, not visible | `Ok` |
| The unseen frame, then a real writer commits an ordinary write | The unseen frame is overwritten: `Ok` |
| The unseen frame, then the process holding the database is killed and a reader opens with SQLite | Recovery accepts the frame and the reader sees the newer version; the call had refused |
| The same four cases written through a connection opened without power-safe overwrite (`psow=0`), so that each commit carries a padding copy, with a transaction that changes only the version | The same results. In particular the unseen newer version is `Error::Unsettled`, never `Error::Incompatible` |
| A visible newer version followed by two ordinary single-page commits, without power-safe overwrite | `Error::Incompatible`: real commits are not taken for repeats |
| A visible newer version whose commit is followed by a real commit of one frame with the same page number, database size and bytes, written into the log by the test | `Error::Unsettled`: a byte-identical real commit takes the conservative side, and is never `Ok` |
| A newer build's migration is the last commit, fully visible | `Error::Unsettled` |
| The same, followed by one more commit; the same, followed by a checkpoint | `Error::Incompatible` both times |
| A newer version in the main file | `Error::Incompatible`, and nothing changed |

**The log.**

| Case | Shows |
| --- | --- |
| A compatible version committed only to the `-wal`, with the `-shm` present and with it removed | `Ok` both times; no `-shm` created; nothing changed |
| The log restarted by a write after a checkpoint, with a newer version in the stale frames left behind it and a compatible one in the main file | `Ok`: frames of an earlier run are not read |
| A transaction that changed the version to a newer one and has not committed | `Ok` |
| A final frame cut short, and a frame with a wrong checksum, each carrying a newer version | `Ok`: the walk stops before it |
| `-wal` missing; `-shm` missing with an empty `-wal`; both missing | `Ok` for a compatible main file, no file created, nothing changed |
| No file; a file with no bytes | `Ok`, and nothing created |
| A file that is not a database | `Error::Corrupt`, and nothing changed |
| A `-journal` beside the database | `Error::RollbackJournal`, and nothing changed |

**Writes and races.**

| Case | Shows |
| --- | --- |
| The directory and every file made read-only to the process, for each state above | The same results. The call needs no write access anywhere |
| A child process opens, commits and closes with a plain connection, so that it removes both sidecars, a bounded number of times, while the parent calls | Every result is `Ok`, and after the child's last close no `-wal` and no `-shm` exists |
| A writer of this process holds the database open, with the `-shm` mapped writable, during the call | The `-shm`'s bytes are unchanged by the call, and the writer's next write succeeds |
| `Db::read_strict` with a file missing | Still `Error::WalUnavailable` when the header/schema probe finds no reportable damage |

In the adopting program, at its command surface:

| Case | Shows |
| --- | --- |
| A mutating command against a newer store that has a compatible audit log | The newer-store error, the audit log's bytes unchanged, no audit lock file, the same names in the data directory |
| The same with no audit log | No audit log and no lock file created |
| A mutating command against a valid store with both files missing | The command succeeds |

## 10. Limits

- **The crate reads the log's format.** The frame walk follows SQLite's documented write-ahead log format, version 3007000, unchanged since SQLite introduced the log. A log in another version is refused.
- **A newer build's migration can read as unsettled, not newer,** until the next commit or checkpoint. The caller stops either way; only the error differs.
- **A log with no frames, and another tool.** A full write by another tool that ends inside the filesystem's timestamp granularity, leaves the same names and tears the one read of the first page would not be seen by the two looks. The crate's own writers cannot produce it, since they keep the `-wal`.
- **The answer is a moment.** The call says what held at one moment during the call. It reserves nothing.
