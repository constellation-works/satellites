---
title: SQLite schema preflight — Decisions
owner: claude
created_date: 2026-11-29
updated_date: 2026-12-26
status: Accepted
feature: sqlite-schema-preflight
doc_role: decisions
summary: Why the check gets its own call, why the crate reads the log's frames itself, why the call decides from two bounds and returns no version, why the main file is read through SQLite, and the choice between a narrower promise and coordination through audit admission, and when a strict read may say that the main file is damaged.
---

# SQLite schema preflight — Decisions

The operator approved every entry but the last with the [design](2_design.md) on 2026-11-30, choosing between the options in the fourth and the sixth; the last, on `Db::read_strict`, is a proposal of December. All of it is built, and the seventh entry records how the build made three of the test states. A first review changed the second entry and reframed the sixth. A second review added the third, and a third review its rule for repeated commit frames and the fourth entry.

## The check gets its own call

**Recorded:** 2026-11 · approved, built
**Code anchors:** `crates/cw-sqlite/src/db/mod.rs::Db::preflight`

### Context

A program needs to know before its first write, with no file created, whether a store is newer than the build, from a store whose `-wal` and `-shm` may be missing. `Db::read_strict` refuses that store, and its refusal was a deliberate choice: it returns a `Reader`, and a reader on the main file alone can read stale pages once a writer appears.

### Decision

A new call makes that one check. `read_strict` keeps its refusal. The alternative was to let `read_strict` fall back to the main file, which would hand out a long-lived reader whose later statements nothing protects.

### Consequences

- A caller that needs rows still needs both files. Only the check is available without them.
- Cost: a second strict entry point to document and test.

## The crate reads the log's frames itself

**Recorded:** 2026-11 · changed after review; approved, built
**Code anchors:** `crates/cw-sqlite/src/connection/wal.rs::walk`

### Context

The first draft read the version through a SQLite connection on the write-ahead log whenever both files existed, and refused a store with log content and no `-shm`. The review found two cases in which that connection writes, against the call's own promise:

- Another tool's last connection closes and removes both files between the call's look and SQLite's open. SQLite then creates a `-wal`.
- A writer of the same process opened first, so the `-shm` is mapped writable for the whole process, and a reader updates read marks in it.

Neither can be turned into a refusal. The first is over before it can be seen, and the second cannot be seen from inside the call.

### Decision

The call opens no SQLite connection on the log and never opens the `-shm`. The crate walks the `-wal`'s frames itself, accepting what SQLite's recovery accepts, and reads the main file through SQLite with `immutable=1`. Every descriptor is read-only. The alternatives were:

- **Keep the SQLite connection and document the two cases.** The promise would then hold only when no other tool closes at that moment and the process holds no writer, which a caller cannot check.
- **Refuse whenever the log has content.** That refuses nearly every store the crate itself wrote, since its writers keep the log.

### Consequences

- The call cannot write, and that is tested with every file read-only.
- A store with log content and no `-shm` is answered. The first draft's indeterminate sidecar state is gone.
- The call no longer shares `read_strict`'s limit on writers of the same process.
- Cost: the crate carries a reader of SQLite's log format, held to SQLite's own behaviour by the tests. The format has not changed since SQLite introduced it, and a log in another version is refused. Each call reads the whole log.

## The call decides from two bounds and returns no version

**Recorded:** 2026-11 · added after a second review; approved, built

### Context

The second draft returned the version in the log's last committed first-page frame. The review found that SQLite writes a commit frame, syncs, and only then records it in the `-shm`. A writer that pauses, fails or dies at the sync leaves a whole commit frame that no reader sees, so the draft could report a version readers do not have. The recorded end of the log is in the `-shm`, and the crate cannot read it safely: SQLite holds its locks on that file, and on POSIX closing any descriptor of a file drops every lock the process holds on it.

### Decision

The call works with a low and a high bound on the version a reader sees, which differ only by the log's final transaction, and returns `Ok`, `Incompatible` or a new `Unsettled`. It returns no number. A third review found that one transaction can end in several commit frames, where SQLite pads a commit to a sector boundary, so the final transaction includes every repeat of its commit frame; a wrong grouping can only lower the low bound. The alternatives were:

- **Refuse any log with content that a writer may be using.** The bytes cannot show whether a writer is there, so this refuses every store the crate's writers have touched.
- **Refuse whenever the final transaction changed the version.** A store whose last commit was a migration this build knows would then refuse every audited write, and since refused commands write nothing, it would stay refused.
- **Return the low bound as the version.** For a visible migration that is the version before it: a stale number.

### Consequences

- `Ok` holds whichever way the final transaction goes, so a compatible migration as the last commit does not refuse anyone.
- A caller gets a decision, not a version. One that needs the number opens a reader.
- Cost: a newer build's migration that is the last commit reads as unsettled, not newer, until the next commit or checkpoint. `Error` gains a variant, and a program that matches it exhaustively adds an arm.

## An unsettled store is refused, and the message says the outcome is uncertain

**Recorded:** 2026-11 · added after a third review; chosen by the operator on 2026-11-30; built

### Context

The usual unsettled store is one a newer build migrated, where the migration is the last commit and every reader already sees it. The files look the same when the newer build died between writing that commit and making it visible, and readers still see the older version.

### Decision

The operator chose the first of three:

- **Refuse with a newer store's exit and an uncertain message (chosen).** The adopting program stops as it does for a newer store. Its message does not say the store is too new: it says a migration to the named version is in the store's log and may not have taken effect yet, names the version this build supports and the older one readers may still see, and says that nothing was written. In the usual case the store is in fact newer. In the rare one, a mutating command is refused while readers still see a compatible store, for as long as the [design](2_design.md) describes in section 3.
- **Report it under its own code (not taken).** Exact, and a second code for scripts and people to handle, for a state that is nearly always just a newer store.
- **Settle it with an ordinary read (not taken).** `Db::read` sees what readers see, so the result is always exact. In a writable directory it can create or rebuild the `-shm` beside a store that may be newer, which is the write the preflight exists to avoid.

### Consequences

- A refused command writes nothing in every case, and no caller handles a new code.
- Cost: a build that could still have written is refused in the rare case. The remedy is the same in every case: upgrade, since a newer build has already written its migration into the store's log.

## The main file is read through SQLite

**Recorded:** 2026-11 · approved, built

### Context

The version is four bytes at a fixed offset, and reading them directly would be the shortest code.

### Decision

The crate opens the main file through SQLite with `immutable=1`. The alternative was to open the file itself and read the header. On POSIX, closing any descriptor of a file drops every lock the process holds on it, SQLite's included, and a direct read would also skip SQLite's own check that the file is a database. The `-wal` is different: SQLite holds no lock on it.

### Consequences

- The crate still never opens a database's main file outside SQLite.
- Cost: one SQLite open where one read would do.

## The promise is narrowed; nothing is held before the audit line

**Recorded:** 2026-11 · chosen by the operator on 2026-11-30; built

### Context

Between the preflight and the audit log's started line, a newer build can migrate the store. The started line and a refusal line are then appended to the log of a store that became newer in that interval. No read, however careful, closes this: it needs something held from the check until the line is appended.

### Decision

The operator chose the first of two contracts:

- **Narrow the promise (chosen).** The adopting program promises an untouched store and audit log when the store was newer before the command began. It fixes the fault that was observed, a store that is newer and stays newer, with this call alone. The remaining case needs a newer build to migrate within the moment between two steps of one command, and costs two audit lines in a format the log already accepts.
- **Coordinate through admission (not taken).** The store's write lock is taken before the started line and held through the command. It closes the gap for every program, changes the order `cw-app` gives every program, and needs its own design and a second round of adoption.

A third path was set aside: preflighting with `Db::read` needs no kit change, and in a writable directory creates a missing `-wal` and `-shm` beside a store the command then refuses, against the rule that a binary writes nothing to state newer than it understands.

### Consequences

- The design is complete with this call, and the adopting program's criterion says "newer before the command began".
- Cost: a store that becomes newer during a command may gain two audit lines.

## Three test states are written into the log by the test

**Recorded:** 2026-11-30 · made while building; the rule and every result are as designed
**Code anchors:** `crates/cw-sqlite/tests/preflight.rs::append_frame`

### Context

Section 9 of the [design](2_design.md) builds the unseen commit with a twin copy, and the build does so. Three other states cannot be produced through SQLite as the table words them:

- **A transaction that changed the version and has not committed.** SQLite writes a transaction's frames before its commit only when its cache spills, and it never spills the first page, which the B-tree keeps referenced for the whole transaction.
- **Stale frames carrying a newer version behind a compatible main file.** A checkpoint copies the newer first page into the main file before the log can restart, so the main file is never compatible there.
- **A byte-identical real commit.** The design already says the test writes it.

### Decision

The test writes those frames itself: a page with the header's salts and a checksum that continues the log's chain, so they are valid frames that differ only where the case says. For the uncommitted transaction it appends the first page at the newer version with a database size of zero. For the earlier run it restarts the log through SQLite, puts the main file's `user_version` back to the compatible one by hand, and also appends a first page at the newer version whose checksum continues the new run's chain and whose salts are the earlier run's, so only the salts tell it apart. Each written frame is held to SQLite's own recovery: a fresh copy of the files is opened and `PRAGMA wal_checkpoint` reports how many frames SQLite accepted.

No SQLite behaviour the design relies on turned out different: a commit through `psow=0` with `synchronous = FULL` carried a padding copy, recovery after the holding process was killed accepted the unseen frame, and the `immutable=1` open touched no file.

### Consequences

- Every case of the three tables is a test through the public API, and none rests on the crate's own frame walk agreeing with itself: SQLite judges the frames the test wrote.
- Cost: the test file carries a short writer of the log's frame format beside the crate's reader of it.

## A strict read may say that the main file is damaged

**Recorded:** 2026-12 · proposed with ORB-41834, not released
**Code anchors:** `crates/cw-sqlite/src/connection/reader.rs::main_file_damage`

### Context

With the `-wal` or `-shm` missing, `Db::read_strict` answered `Error::WalUnavailable` whatever the main file held. For a file that is no database that sends the user to an ordinary read, which cannot help. Four programs look at the file themselves in that case, each with its own copy of the code.

### Decision

The strict read probes the main file header and schema through SQLite, read-only, with `immutable=1`. It does not inspect every table or index page; `WalUnavailable` does not certify data pages. No reader comes out of the probe, so the first decision on this page stands. Three rules limit when it reports damage:

- With a `-journal` beside the file it is not asked, since the journal may put any page back.
- With content in the log, only a file that is no database at all counts. A checkpoint that stopped half way leaves a first page that names more pages than the file has, and the log still holds them.
- The files must be the same before and after the look. When they are not, the call looks again, three times at most, and then answers `Error::WalUnavailable`.

### Consequences

- Programs can use the probe for damage it detects, but need further checks for other pages.
- Damage other than not-a-database with a nonempty log is still `Error::WalUnavailable`; later queries may detect other damage.
