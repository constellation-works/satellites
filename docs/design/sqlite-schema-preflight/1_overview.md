---
title: SQLite schema preflight — Overview
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Draft
feature: sqlite-schema-preflight
doc_role: overview
stage: designing
next: The operator approves or changes the design.
summary: cw-sqlite gains a call that reports a database's schema version through read-only descriptors alone, also when its WAL files are missing, so a program can refuse a newer store before it writes anything beside it.
---

# SQLite schema preflight — Overview

Proposed. The operator has not approved it and nothing is built. `cw-sqlite` gains one call, `Db::schema_version`, which reports the schema version of a database and cannot create or change a file: every descriptor it holds is read-only. It answers for a database whose `-wal` and `-shm` are missing, which `Db::read_strict` refuses. A review of the first draft found two cases in which that draft could still write, and this version removes the path that allowed them ([decisions](4_decisions.md)). The [design](2_design.md) holds the rules and the [decisions](4_decisions.md) the choices behind them.

## 1. Motivation

Seen on 2026-11-29 in a program built on the kit:

| Observed | Cause in the kit |
| --- | --- |
| A mutating command aimed at a store a newer build had migrated was refused, and still left two lines in the store's audit log | `cw-app` appends the started line before the command runs. The schema version is first checked when the command opens its writer, after that line |
| The repair called `Db::read_strict` before the started line. It then refused every write to a valid store whose `-wal` and `-shm` were missing | `read_strict` refuses a missing `-wal` or `-shm` without reading a page, because the main file alone may lack committed pages |
| The crate's other read, `Db::read`, answers that store, and creates the missing files beside a store the command is about to refuse | In a directory the process can write, SQLite creates a missing `-wal` and `-shm` when a reader opens |

A store loses both files when a connection that does not keep them closes last, as the `sqlite3` shell does, and when only the main file is copied or restored. The crate's own writers keep them.

## 2. Core Concepts

- **Schema preflight.** A program's check, before its first write of any kind, that the store is not newer than the build. It is an admission check. The writer's check under the write lock stays the guard.
- **First page.** The page that holds `user_version`. Its newest committed copy is either in the main file or in a frame of the `-wal`.
- **Frame walk.** The crate's own read of the `-wal`: it accepts the frames SQLite's recovery accepts and finds the last committed copy of the first page. It never opens the `-shm`.
- **Indeterminate.** The version could not be shown. The call refuses, and the caller stops before it writes.

## 3. At a Glance

| Concern | File |
| --- | --- |
| The call | [`crates/cw-sqlite/src/db/mod.rs`](../../../crates/cw-sqlite/src/db/mod.rs) |
| The frame walk and the two looks around it | a new module under [`crates/cw-sqlite/src/connection/`](../../../crates/cw-sqlite/src/connection/) |
| The main-file read | [`crates/cw-sqlite/src/connection/reader.rs`](../../../crates/cw-sqlite/src/connection/reader.rs) |
| Tests | a new `crates/cw-sqlite/tests/schema_version.rs` |
| What a reader of the crate is told | [`crates/cw-sqlite/README.md`](../../../crates/cw-sqlite/README.md) |

## 4. Who takes it

A program takes the call when it moves its kit pin, and calls it where it needs the check. `Db::read`, `Db::read_strict`, `Db::write` and `Db::open_writer` do not change, so a program that does not call it sees no difference.
