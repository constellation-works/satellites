---
title: cw-kit — Decisions
owner: claude
created_date: 2026-12-08
updated_date: 2027-01-01
status: Accepted
feature: cw-kit
doc_role: decisions
summary: The choices behind the kit - where it lives, who owns the chokepoint, SQLite for the store and a file for the audit, the store layout and its seam for a second driver, write-ahead audit, singular names, Orbit keeping its own code, gates travelling with the standards sync, cw-mcp's runtime, and the inputs the audit line leaves out.
---

# cw-kit — Decisions

The operator approved these choices in the umbrella's proposal between 2026-11-24 and 2026-11-26, and all are built. This file summarises each as a decision with its reason; the questions as they were put, the recommendations, and the operator's own wording stay in the umbrella proposal (`docs/design/cw-kit/1_overview.md`, section "Settled by Daniel", constellation repository, pinned at `0651d3d`) and are not copied here. The [design](2_design.md) says what the code does.

## The kit lives in satellites

**Recorded:** 2026-11 · approved 2026-11-24

### Context

Mechanism was copied per project and a fix reached no other copy. A template is a copy, so a fix made in the template reaches no existing project, which is the cost being removed.

### Decision

The kit is crates in this repository, the one set up for reusable crates, where `cw-supervise` was already going and the pinned-commit rule was already decided. Alternatives passed over: library crates inside the template repository (one repository, but a template that is also a dependency, which init must not copy); a private repository (no semver exposure, one more repository to keep).

### Consequences

- A project depends on a pinned commit until releases are published, which are the operator's.
- Every crate here is public API with semver; the surface can still change until the first release.

## The kit owns the chokepoint

**Recorded:** 2026-11 · approved 2026-11-24

### Decision

`cw-app` owns `exec`, the command context, environment capture and the audit log. The alternative was `runtime/` copied in each project's core.

### Consequences

- A project's apps are written against a kit trait, so a change to that trait touches every project at its next bump. That is the cost of yes; the benefit is that audit, the clock, the actor and error translation have one definition for every surface.

## The example store is SQLite, and the audit log is a file

**Recorded:** 2026-11 · approved 2026-11-24 · amended by the write-ahead entry below

### Context

Four projects used SQLite, and the template's single JSON document rewritten whole on every write was the small-scale starting point that did not scale. One project kept audit rows in SQLite and had to add a spool directory for the lines it could not write while another writer held the database.

### Decision

The example store is SQLite; the audit log is an append-only file under its own lock, which needs no spool. Audit rows in each project's SQLite store were set aside.

## Orbit keeps its own code

**Recorded:** 2026-11 · approved 2026-11-24

### Decision

Orbit is not moved onto the kit; the kit borrows its fixes. Orbit is a long-running system with a pool, shared locks, a forward-compatible migration ledger and a large supervisor. The kit is sized for a command-line tool.

## Gates travel with the standards sync

**Recorded:** 2026-11 · approved 2026-11-24

### Decision

Each project keeps one small policy file (its crates, the allowed edges, the modules allowed to name a dependency), and the scripts that read it arrive with the sync that vendors `docs/standards/` read-only, so a new layout rule reaches every project with the standard that states it. Alternatives passed over: a gate binary in the kit (versioned with the code, but a tool every project must build); copied scripts (no new mechanism, and the drift the proposal starts from).

### Consequences

- This repository's own scripts (`check-dependency-direction.sh`, `check-architecture-map.sh`, `check-mcp-private-runtime.sh`) are the kit's instance of the rule, not the shared mechanism; the per-project policy file and its sync are not built here.

## cw-mcp is built on rmcp with a private tokio runtime

**Recorded:** 2026-11 · approved 2026-11-24

### Decision

As Orbit's server is. The alternative was a hand-written synchronous stdio loop, which needs no runtime but leaves protocol upkeep with us. The runtime and the SDK stay private to the crate, enforced by `scripts/check-mcp-private-runtime.sh`.

## The proposal supersedes two template non-goals

**Recorded:** 2026-11 · approved 2026-11-24

### Decision

The earlier template scope listed "shared crates for the output and store code" and "parts seen in one copy with no caller in the template" as non-goals. The kit supersedes both: the count that mattered was copies across every project, not copies made from the template. The template scope was amended the same day; that is the template's record, not this repository's.

## The store's mechanism module is `driver/sqlite/`, and it holds no query

**Recorded:** 2026-11 · approved 2026-11-25

### Context

The template's store first held its file name, every schema step and the open call in one `db/` module, with the SQL in the driver.

### Decision

- A driver sets one storage mechanism up once and returns a handle; a repository is one record's use of that handle. The driver runs no query.
- `driver/sqlite/mod.rs` builds a `cw_sqlite::Db` with the file name, lock wait and ordered schema steps. `driver/sqlite/schema/` has one module per table; `schema/mod.rs` is the single append-only list naming each table's steps in order. It is one database, so a write that touches two records is one transaction, and `cw_sqlite` takes one step list per database. Inserting a step for an earlier table would renumber every later step, and a shipped step is never reordered (STD-03 §R23), so a step that changes two tables lives in the file of the table it creates or alters while `mod.rs` sets its place.
- `repository/<record>.rs` holds that record's SQL and its mapping from rows to contract shapes.
- A statement that changes the schema appears only under `driver/sqlite/schema/`; `rusqlite` is named only inside the store crate, through `cw_sqlite`'s re-export; no contract carries a `rusqlite` type.
- A project that stores records as files adds `driver/fs/` for shared setup (the root, path layout, lock, format version and upgrades); each record's path and operations go in its repository.
- `driver/` is kept even with one mechanism, because another store already had `driver/sqlite/` beside `driver/file/` and a second driver is expected later.

Passed over: keeping `db/`; putting the SQL in the driver.

## The store keeps a seam for a second driver, and builds no port for one yet

**Recorded:** 2026-11 · approved 2026-11-25

### Context

Orbit's artifacts started as files and moved to SQLite. The question was whether to add an abstraction up front over the repositories.

### Decision

Four rules in place of a trait layer:

1. The core reaches a record only through `snapshot.<record>()` and `tx.<record>()`; stated as a rule and gated.
2. The repository surface stays independent of its driver: repositories accept queries and return owned contract values.
3. A second driver goes in as `repository/<record>/{mod.rs, sqlite.rs, <other>.rs}`, the operations in `mod.rs` and one file per driver. The driver still holds no query.
4. Store tests go through the store's public API only, so a second driver is checked by the same tests.

### Consequences

- Not built: no trait per repository and no driver chosen at run time. A trait with one implementation takes its shape from SQLite; the transaction, not the dispatch, is the hard part (records on two mechanisms cannot share one write transaction); and Orbit's move from files to SQLite was a migration, which needs callers that do not know the mechanism, not a run-time choice. If dispatch is ever built, the form with the least cost is an enum inside `Tx` and `Snapshot`.

## Module names are singular

**Recorded:** 2026-11 · approved 2026-11-25

### Decision

Singular names everywhere except the names Cargo fixes (`tests/`, `examples/`, `benches/`): `app/`, `contract/`, `repository/note.rs`, `driver/`, `schema/note.rs`. The rule is a scribe standard that reaches the canon through the intake; the template follows it in its own repository.

## The audit is write-ahead

**Recorded:** 2026-11 · approved 2026-11-26 · amends the SQLite-and-file entry

### Context

`exec` once kept the record in memory and appended its one line after the output, and a failed append came back as a warning. A crash, a kill, or a failed append after the command committed left a write with no audit line. scribe commits its audit row in the same transaction as the data, so adopting the kit would have lost it that guarantee.

### Decision

Before a mutating command runs, `exec` appends a started line; when that append fails the command does not run. After the output a second line carries the outcome under the same id, and a failure to write it stays a warning because the command has already run. A started line with no outcome reads as unknown, never as success or failure. Read-only commands write nothing. An itemized command writes its started lines before the commit rather than before the run, and its outcome lines after the reply, or at the commit when it calls `Batch::committed()` (see the [design](2_design.md#5-cw-app)).

Passed over: accepting the loss window for scribe and handling its old file format apart; audit rows in each project's SQLite store.

### Consequences

- Two appends for each mutating command, and one step in the line format. Later format steps added the subject on the started line, itemized commands, the instruction's session and message ids, and host identity ([audit-host-identity](../audit-host-identity/4_decisions.md)).

## The audit line records no command inputs

**Recorded:** 2027-01 · waiver (ORB-45245)

The operator approval described at the top of this file does not cover this entry: it records where the code stands against a rule that arrived later.

### Context

`STD-02@16 §R56` says each audited action records who acted, what was done, when, its inputs (or a digest of them) and its outcome. A `cw-app` audit line records the others, and has no field for inputs: it names the command and, when known, the record it acted on (see the [design](2_design.md#5-cw-app)). R56 binds this repository's `stateful` profile.

### Decision

- **Deviates from:** `STD-02@16 §R56`, in the inputs only.
- **Scope:** every line `cw-app` writes to `audit.jsonl`, through `exec` or `AuditLog::append`. A line holds no argument value, no digest of the arguments and no placeholder for them.
- **Why:** Argument values are kept out of the log on purpose, because they can hold secrets or free text. The kit cannot compute a digest itself: `App::Command` is a plain generic type, with no bound that gives the kit its bytes in a stable form.

### Consequences

- The log says which command ran against which record and how it ended, not what it was asked to write.
- Adding a digest changes the persisted line format and the public `App` contract, so it needs the owner's decision. Remove this waiver when the line records one.
