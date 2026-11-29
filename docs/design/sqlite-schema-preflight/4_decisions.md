---
title: SQLite schema preflight — Decisions
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Draft
feature: sqlite-schema-preflight
doc_role: decisions
summary: Why the version gets its own call, why the main file may answer only when the log holds nothing, why an indeterminate store is refused, and why nothing is held through audit admission.
---

# SQLite schema preflight — Decisions

Every entry is proposed with the [design](2_design.md). The operator has approved none, and none is built.

## The version gets its own call

**Recorded:** 2026-11 · proposed
**Code anchors:** `crates/cw-sqlite/src/db/mod.rs::Db::schema_version`

### Context

A program needs the schema version before its first write, with no file created, from a store whose `-wal` and `-shm` may be missing. `Db::read_strict` refuses that store, and its refusal was a deliberate choice: it returns a `Reader`, and a reader on the main file alone can read stale pages once a writer appears.

### Decision

A new call returns the version and nothing else. `read_strict` keeps its refusal. The alternative was to let `read_strict` fall back to the main file, which would hand out a long-lived reader whose later statements nothing protects.

### Consequences

- A caller that needs rows still needs both files. Only the version is available without them.
- Cost: a second strict entry point to document and test.

## The main file answers only when the log holds nothing

**Recorded:** 2026-11 · proposed

### Context

With `immutable=1` SQLite reads the main file and ignores the `-wal`. With content in the `-wal` that read can miss a committed migration, and report a newer store as compatible.

### Decision

The main file answers when the `-wal` is absent or empty, and the read sits between two looks at the files that must agree. The alternatives were to refuse every store with a missing file, which refuses valid stores, and to always read the main file, which reads stale versions.

### Consequences

- A store at rest with no sidecars is answered, and a store with unfinished log content is never answered from the main file.
- Cost: the two looks compare names, sizes and times, not content. Section 9 of the design states what they cannot see.

## The main file is read through SQLite

**Recorded:** 2026-11 · proposed

### Context

The version is four bytes at a fixed offset, and reading them directly would be the shortest code.

### Decision

The crate opens the main file through SQLite with `immutable=1`. The alternative was to open the file itself and read the header. On POSIX, closing any descriptor of a file drops every lock the process holds on it, SQLite's included, and a direct read would also skip SQLite's own check that the file is a database.

### Consequences

- The crate still never opens a database file outside SQLite.
- Cost: one SQLite open where one read would do.

## An indeterminate store is refused

**Recorded:** 2026-11 · proposed

### Context

A `-wal` with content and no `-shm` could be resolved by reading the log's frames in the crate, or by letting SQLite rebuild the index.

### Decision

The call refuses, and the caller stops before writing. The alternatives were to parse the write-ahead log in the crate, which copies SQLite's recovery and must track it, and to fall back to an ordinary read, which creates files beside a store that may be newer.

### Consequences

- The call never writes, in any state.
- Cost: a store in that state refuses mutating commands until an ordinary read or write of it rebuilds the index. The error says so. The state comes from a partial copy, not from the crate's own writers.

## Nothing is held through audit admission

**Recorded:** 2026-11 · proposed

### Context

Between the preflight and the audit log's started line, a newer build can migrate the store. The started line and a refusal line are then appended to a store that became newer in that gap.

### Decision

The gap stays open and is documented. Two alternatives were weighed:

- **No kit change: preflight with `Db::read`.** It answers every store, and in a writable directory it creates a missing `-wal` and `-shm` beside a store the command then refuses. That needs a recorded deviation from the rule that a binary writes nothing to state newer than it understands.
- **A different admission order: take the store's write lock before the started line and hold it through the command.** It closes the gap completely. It changes the order `cw-app` gives every program, and the writer's open that takes the lock creates the missing `-wal` and `-shm` beside a store that may be newer.

### Consequences

- A refused command leaves the store, its sidecars and the audit log as they were, except when a newer build migrates inside the gap.
- Cost: in that case two lines in the kit's audit format reach the newer store's log. The store itself is still protected by the writer's check under the write lock.
