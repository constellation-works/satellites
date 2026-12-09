---
title: cw-kit — Overview
owner: claude
created_date: 2026-12-08
updated_date: 2026-12-08
status: Accepted
feature: cw-kit
doc_role: overview
stage: built
summary: Why the kit exists, what it is, and where it stops - versioned crates in satellites that hold the mechanism every constellation command-line program repeats (errors, files and locks, SQLite, the command chokepoint and audit, the CLI surface, an MCP surface, a subprocess runner, Git, test support), so a fix is written once and reaches a project as a version bump.
---

# cw-kit — Overview

The kit is the set of `cw-*` crates in this repository. This folder is satellites' own design for them as a whole: why they exist, the rule that decides what may enter, how they depend on each other, and the choices behind that. Each crate's README documents its calls and guarantees; the [design](2_design.md) holds the cross-crate rules and, crate by crate, which behaviour the kit took where earlier copies disagreed; the [decisions](4_decisions.md) hold the choices.

It carries over the still-live rationale of the umbrella's proposal at `docs/design/cw-kit/` (constellation repository, pinned at `0651d3d`; `1_overview.md` and `2_design.md`). That proposal is history. Where it differs from the code, the code and this folder win; [design, section 12](2_design.md#12-what-the-proposal-said-that-no-longer-holds) lists the differences. The dated survey figures below are the proposal's, read on 2026-11-24, and are kept as the evidence for the decisions, not as a description of today's projects.

## 1. Motivation

A survey of the constellation's command-line programs (orbit, scribe, nebula, orbit-research and the Rust CLI template; orbit-office and orbit-graph were read only as far as their manifests) found the same mechanism written once per project:

| Concern | Separate copies | Where |
| --- | --- | --- |
| Atomic write, private files, symlink and owner checks | 5 | every program surveyed |
| File locks with a deadline and a holder record | 5, on three lock crates | the same five |
| SQLite open, pragmas and migrations | 4, on three `rusqlite` versions | orbit, scribe, orbit-office, orbit-graph |
| Output sink, colour and terminal decision, broken pipe | 5 | all five |
| Error rendering, stable codes, exit codes | 5 | all five |
| Data directory and environment capture | 5 | all five |
| Test support (temp roots, isolated `HOME`, goldens) | 5 | all five |
| Layout gates (dependency-direction scripts) | 5, from 72 to 2,327 lines | all five |
| Subprocess runner | 5 | orbit, scribe, nebula, orbit-research, orbit-office |
| Audit guard for mutating commands | 3 | orbit, scribe, the template |
| Logging setup | 3 | orbit, scribe, the template |
| MCP server | 1 | orbit |

Four things followed from the copies:

- **They disagree, so each project has a different set of bugs.** The survey counted eleven differences in the file and lock code and twelve in the SQLite code. Examples: one project refused a state file with any group or other permission bit while another refused only a writable one; three projects cleared a lock's holder record on release and the template did not; one polled a lock from 1 ms to 10 ms (an incident fix, ORB-15797) while the others polled flat at 10, 20 or 50 ms; one took two locks with no deadline; one refused a database newer than the binary and another opened it read-only; four JSON error envelopes were in use.
- **A fix has no way back.** Incident fixes (a symlink swapped in at a lock file, a re-entrant lock deadlock, a FIFO blocking an open, a pragma helper failing on a read-only directory, acknowledged writes lost under `synchronous=NORMAL`) each lived in one project.
- **A copied frame did not hold as a project grew.** A project made from the template drifted to a layout sliced by layer within three weeks, because the gates that hold a layout were copied files too.
- **The earlier template scope ruled the fix out** only because it counted copies made from the template. Counted across every project, a second copy existed for every row above except the MCP server.

## 2. Core Concepts

- **Kit.** Versioned crates in this repository that hold mechanism and never name a project's record, command, rule or error code. A project depends on them by a pinned commit until the operator publishes a release.
- **Frame.** The layout a new project starts in: a surface crate that only maps, a core crate that holds the apps, a store crate that holds persistence. The frame is copied once and lives in the Rust CLI template's repository, not here; see [design, section 10](2_design.md#10-the-frame-the-kit-serves).
- **The rule between them.** The kit holds mechanism; the frame holds the project's shape and no mechanism.
- **Unit and kind.** A unit keeps its own typed error and writes one `From` impl naming a `Kind` and a stable code. Kit crates have kinds and no codes: the project owns its codes.

## 3. Goals and non-goals

Goals:

- A mechanism every project needs is written once, tested once, and reaches every project as a version.
- Where the existing copies disagreed, the kit takes the safer behaviour and records which incident it came from.
- A project adds a surface (an MCP server beside the command line) without adding a rule: both reach the same entry point and return the same JSON.

Non-goals:

- **Moving Orbit onto the kit.** Orbit is a long-running system with a connection pool, shared locks, a migration ledger with forward compatibility and a supervisor of about 5,400 lines. The kit is sized for a command-line tool; Orbit is the reference the kit borrows fixes from.
- **Publishing to crates.io.** Releases are the operator's.
- **An async kit.** Every copy surveyed was synchronous except Orbit's MCP server. Only `cw-mcp` contains a runtime, and it keeps it private.
- **Native Windows as a supported host.** The kit compiles there and some crates work; owner and mode checks are Unix. Linux, macOS and WSL2 are supported.
- **Anything with one copy or none.** The umbrella's `3_vision.md` listed what was considered and left out; the per-crate "Left out" lists in the READMEs and the [design](2_design.md) carry what still matters.

## 4. At a Glance

| Crate | Holds | Depends on (kit) |
| --- | --- | --- |
| [`cw-base`](../../../crates/cw-base/) | The one `Error` and its `Kind`; a clock to inject; one timestamp format | nothing |
| [`cw-fs`](../../../crates/cw-fs/) | Atomic write, owner-only files and directories, bounded reads, append, one advisory lock | `cw-base` |
| [`cw-sqlite`](../../../crates/cw-sqlite/) | One private database: open a writer or a reader, fixed pragmas, one write transaction, append-only migrations, schema preflight | `cw-base`, `cw-fs` |
| [`cw-app`](../../../crates/cw-app/) | The command chokepoint, the context a command runs in, environment capture, the audit log | `cw-base`, `cw-fs` |
| [`cw-cli`](../../../crates/cw-cli/) | The terminal decision, the output sink and tables, error rendering and exit codes, logging, grouped help | `cw-base`, `cw-app` |
| [`cw-mcp`](../../../crates/cw-mcp/) | A stdio MCP server over typed tools; one mapping from `Error` to a tool error | `cw-base`, `cw-app` |
| [`cw-supervise`](../../../crates/cw-supervise/) | The bounded subprocess runner ([own design](../cw-supervise/1_overview.md)) | nothing |
| [`cw-git`](../../../crates/cw-git/) | Running `git` and reading its output ([own design](../cw-git/1_overview.md)) | `cw-base`, `cw-supervise` |
| [`cw-testkit`](../../../crates/cw-testkit/) | Temp roots, a child command with an isolated environment, golden files | nothing |

The edges are enforced by [`scripts/check-dependency-direction.sh`](../../../scripts/check-dependency-direction.sh) and drawn in [`ARCHITECTURE.md`](../../../ARCHITECTURE.md).

## 5. Who takes it

A project takes a crate when it moves its kit pin and drops its own copy. The proposal's adoption plan was the template first, as the kit's integration test, then scribe, nebula, orbit-research, orbit-office and orbit-graph, each in its own workspace and each taking the crates it had a copy of; Orbit takes nothing. Which project has adopted what is that project's record, not this repository's; [design, section 11](2_design.md#11-adoption) keeps the reasoning. A kit change cannot break a project until that project bumps its pin, so the cost of a change moves to the bump.

## 6. Risks that still hold

- **A kit change can break every project at once**, at its next bump. The template is the first consumer and its CI is the kit's integration test, one commit behind.
- **A public repository carries semver from its first release.** Nine crates are a larger surface than one. Until the operator publishes, the pin is a commit and the surface can still change.
- **The wrong abstraction is shared by everyone.** Hence the [entry rule](2_design.md#1-what-may-enter-the-kit): only what two or more projects already wrote, in the shape most converged on, with each choice between copies recorded.
- **A rule change and its code change span repositories.** A standard, the kit and the template move in three places; the canon drift routine files the sync task for the first.
