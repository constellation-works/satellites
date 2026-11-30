---
title: cw-git — Overview
owner: claude
created_date: 2026-11-30
updated_date: 2026-11-30
status: Draft
feature: cw-git
doc_role: overview
stage: design
next: The operator decides the scope, the API and the adoption order.
summary: A proposed kit crate that owns how a command-line tool runs the git program, so the environment, the argument rules and the output readers have one definition instead of one per tool.
---

# cw-git — Overview

This is a proposal. Nothing here is built, and nothing is built before the operator approves it. The kit has no git crate. Three constellation tools run the `git` program, each with its own code for it. This proposes one kit crate, `cw-git`, that owns how `git` is run and how its output is read, and leaves to each tool what it does with git. The [design](2_design.md) holds the rules and the API, and the [decisions](4_decisions.md) the choices that are the operator's.

## 1. Motivation

Read on 2026-11-30 from each tool's `agent-main`:

| Tool | Where git is run | What it is built on |
| --- | --- | --- |
| canon | One module, `canon-core/src/git/`, with 17 tests | `cw-supervise` |
| nebula | One runner, `nebula-core/src/git.rs`, with its own supervisor, signal forwarding and repository discovery beneath it | `std::process`, `rustix`, `libc`; no kit crate |
| orbit | `orbit-common/src/fs/git.rs`, a second runner in the engine, and about nine more places that build a git child themselves | Orbit's own process supervisor; no kit crate |

The three agree on little that matters for safety:

| Rule | canon | nebula | orbit (`orbit-common`) |
| --- | --- | --- | --- |
| Variables that move the repository (`GIT_DIR`, `GIT_INDEX_FILE`, …) kept from the child | all (cleared environment) | 15, by name | `GIT_DIR`, `GIT_CONFIG*` |
| Discovery stopped at a ceiling | yes | yes | no |
| System and global config | off | on, deliberately | on |
| An argument from input cannot be read as an option | checked for revisions | per call, by hand | an allow-list of subcommands and options |
| Outcome decided by exit code, not by text | yes | yes | mostly; one retry rule reads stderr |

Each rule was learned by one tool and is missing from another. A list of what a git child may inherit is a security list ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10 to §R12), and three copies of it drift.

## 2. Core Concepts

- **Profile.** How much of the machine a git child sees. Two are proposed. **Sealed**: the child sees the repository's objects and nothing of the operator's setup, for a read whose answer must depend on the commit alone. **Operator**: the child is the operator's own git, with their identity, signing, hooks and credentials, for a commit made on their behalf.
- **Call.** One run of one git subcommand, built so that an option can only be written in source and a value from input can only be a value.
- **Reply.** The exit code and the standard output of a call. Which exit codes are answers is stated by the call; any other is an error.
- **Object read.** A typed read of a commit: its full id, the entries of a directory, the bytes of blobs. Two tools need each of the three today.

## 3. At a Glance

| Concern | Where |
| --- | --- |
| The crate | a new `crates/cw-git/`, on `cw-base` and `cw-supervise` |
| The code it starts from | canon's `canon-core/src/git/mod.rs` and its tests, moved |
| What stays with each tool | [design, section 8](2_design.md#8-what-stays-with-each-tool) |
| The order tools take it | [design, section 9](2_design.md#9-adoption) |

## 4. Who takes it

canon first, because its module is the starting code and already runs on the kit. nebula second, after `cw-supervise` gains two things nebula's own supervisor has. orbit last, and only under a design of its own in orbit: it has no kit dependency today, its own supervisor, and several hundred call sites. Each tool takes the crate when it moves its kit pin; none is changed by this crate being built.
