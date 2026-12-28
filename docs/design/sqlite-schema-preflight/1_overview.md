---
title: SQLite schema preflight — Overview
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-30
status: Accepted
feature: sqlite-schema-preflight
doc_role: overview
stage: built
next: Programs take the call when they move their kit pin.
summary: cw-sqlite gains a call that says, through read-only descriptors alone, whether a database is newer than this build, also when its WAL files are missing, so a program can refuse a newer store before it writes anything beside it.
---

# SQLite schema preflight — Overview

The operator approved this design on 2026-11-30, and it is built. `cw-sqlite` gains one call, `Db::preflight`, which says whether a database is newer than this build and cannot create or change a file: every descriptor it holds is read-only. It answers for a database whose `-wal` and `-shm` are missing, which `Db::read_strict` refuses. Three reviews of earlier drafts each found a fault, and the [decisions](4_decisions.md) record what changed. The [design](2_design.md) holds the rules.

## 1. Motivation

Seen on 2026-11-29 in a program built on the kit:

| Observed | Cause in the kit |
| --- | --- |
| A mutating command aimed at a store a newer build had migrated was refused, and still left two lines in the store's audit log | `cw-app` appends the started line before the command runs. The schema version is first checked when the command opens its writer, after that line |
| The repair called `Db::read_strict` before the started line. It then refused every write to a valid store whose `-wal` and `-shm` were missing | `read_strict` refuses to return rows when `-wal` or `-shm` is missing, because the main file alone may lack committed pages. It may read diagnostic header and schema pages first |
| The crate's other read, `Db::read`, answers that store, and creates the missing files beside a store the command is about to refuse | In a directory the process can write, SQLite creates a missing `-wal` and `-shm` when a reader opens |

A store loses both files when a connection that does not keep them closes last, as the `sqlite3` shell does, and when only the main file is copied or restored. The crate's own writers keep them.

## 2. Core Concepts

- **Schema preflight.** A program's check, before its first write of any kind, that the store is not newer than the build. It is an admission check. The writer's check under the write lock stays the guard.
- **First page.** The page that holds `user_version`. Its newest committed copy is either in the main file or in a frame of the `-wal`.
- **Frame walk.** The crate's own read of the `-wal`: it accepts the frames SQLite's recovery accepts. It never opens the `-shm`.
- **Bounds.** The walk cannot tell whether the last transaction in the log is visible to readers yet. So the call works with two versions: the lowest a reader can see now, and the highest a reader can see now or after recovery.
- **Unsettled.** The bounds lie on both sides of this build's last step. The call refuses, and the caller stops before it writes.

## 3. At a Glance

| Concern | File |
| --- | --- |
| The call | [`crates/cw-sqlite/src/db/mod.rs`](../../../crates/cw-sqlite/src/db/mod.rs) |
| The frame walk | [`crates/cw-sqlite/src/connection/wal.rs`](../../../crates/cw-sqlite/src/connection/wal.rs) |
| The bounds, the decision and the two looks | [`crates/cw-sqlite/src/connection/preflight.rs`](../../../crates/cw-sqlite/src/connection/preflight.rs) |
| The main-file read | [`crates/cw-sqlite/src/connection/reader.rs`](../../../crates/cw-sqlite/src/connection/reader.rs) |
| The new refusal | [`crates/cw-sqlite/src/error/mod.rs`](../../../crates/cw-sqlite/src/error/mod.rs) |
| Tests | [`crates/cw-sqlite/tests/preflight.rs`](../../../crates/cw-sqlite/tests/preflight.rs) |
| What a reader of the crate is told | [`crates/cw-sqlite/README.md`](../../../crates/cw-sqlite/README.md) |

## 4. Who takes it

A program takes the call when it moves its kit pin, and calls it where it needs the check. `Db::read`, `Db::read_strict`, `Db::write` and `Db::open_writer` do not change. `Error` gains one variant, so a program that matches it exhaustively adds an arm.
