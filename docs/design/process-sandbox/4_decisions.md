---
title: cw-sandbox — Decisions
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-19
status: Draft
feature: process-sandbox
doc_role: decisions
summary: The choices behind the cw-sandbox port - that it is a port, where the line with Orbit falls, what the crate ships, how it is released and pinned, and what happens to the earlier proposal and task.
---

# cw-sandbox — Decisions

Nothing here is approved yet. Three entries follow from the operator's order of 2026-12-19 and are written as proposed. Four are marked **open**: each is a choice for the operator, with one recommendation. The [design](2_design.md) is written as if every recommendation is accepted, and says where it would change if one is not.

## The crate is a port of Orbit's code, not a new design

**Status:** proposed · follows from the operator's order of 2026-12-19
**Principles:** CP-5 over CP-2: Orbit's goldens and sandbox suites can prove a port and cannot prove a redesign.

### Context

On 2026-12-04 this folder proposed a new crate around a `Boundary` of path roots with a network rule stricter than anything Orbit runs. It was never approved. On 2026-12-19 the operator ordered Orbit's generic sandbox modules ported instead. ORB-18147 had already asked for a port in the same terms: keep the algorithms, and prove with goldens that nothing changed.

### Decision

An algorithm moves as it is. Only the types at the crate's edge change. A behaviour change the port turns up is filed as its own task and lands after the stage's switch, never inside a stage ([design, section 1](2_design.md#1-the-method)). This is the standing rule for every later question of the form "should the crate do this better than Orbit does": not during the port.

The alternative was to build the 2026-12-04 design and have Orbit adapt to it. It gives a smaller, cleaner API, and it gives up the only evidence available that a confined child is still confined: every Orbit profile would compile to different bytes.

The earlier proposal's six open entries close as follows.

| Earlier entry | Closes as |
| --- | --- |
| Build now, or wait for a second adopter | Build now; Orbit is the adopter. |
| Ship a list of credential paths | None; see [the crate ships no path list](#the-crate-ships-no-path-list). |
| Bubblewrap and the polite stop | `--new-session` stays, as Orbit ships it. The stop behaviour is a documented limit ([design, section 10](2_design.md#10-limits)). |
| What Landlock ABI v1 requires | What Orbit requires: 2 to start, 3 for writes, 4 for the TCP rule. No UDP rule. |
| Raw syscalls or the `landlock` crate | Raw syscalls, as ported. Changing the syscall layer is a behaviour change and waits. |
| One crate, or one per backend | One crate. |

### Consequences

- The crate's surface follows Orbit's shape: ordered rule lists and clause-by-clause writers, where the earlier proposal had one small `Boundary`.
- Known weaknesses are ported too, and listed per stage so that they are seen ([design, section 8](2_design.md#8-security-review-per-stage)).
- Cost: improvements that would be cheap to make while the code is open wait for tasks of their own.

## The crate owns clauses and Orbit keeps the assembly

**Status:** open · recommended: clauses move, the two profile compilers stay in Orbit as assemblers
**Paths:** orbit `crates/orbit-exec/src/linux_sandbox/argv.rs::compile_plan_with_namespace`, `crates/orbit-exec/src/macos_sandbox/compile.rs::compile_macos_sandbox_profile_with_env`
**Principles:** CP-7 over CP-3: a generic core with Orbit's specifics at the edge, at the price of the profile order living in Orbit while the clauses live here.

### Context

The two compilers are where mechanism and policy are woven together. `compile_plan_with_namespace` goes from git metadata to scratch anchors, Cargo cache binds, rule mounts, the `/tmp/orbit-workspace` alias and credential masks in one function. The macOS compiler opens with an agent posture (`(allow file-read*)`, the Mach and IOKit classes, two MAC system-call allowances Codex needs) before it reaches a rule. ORB-18147 read both files as moving whole.

### Options

- **Clauses move; assembly stays (recommended).** The crate offers each generic step as a clause on a writer. Orbit's compilers shrink to the list of clauses in Orbit's order, with Orbit's own clauses between them. The goldens stay byte-identical because the order never left Orbit.
- **The compilers move whole, with Orbit's policy as data.** The crate takes one profile value with a slot for every Orbit-specific step: cache binds, aliases, provider carve-outs, the preamble. A second adopter gets a one-call sandbox. Every Orbit quirk becomes public API under semver, and the slot order is frozen to Orbit's.
- **Primitives only.** Wrapper trust, probes, escaping and the Landlock syscalls move; rule compilation stays in Orbit. The smallest crate, and it leaves out the parts hardest to get right: a deny inside an allow, and the rename-aside pins.

### Consequence of the recommendation

A second adopter assembles its own profile from clauses, with the crate's example as a starting point, and does not get a single call that does it all. Cost: the assembly, roughly 1,000 lines by estimate, stays in Orbit, and a reader follows a profile across two repositories.

## The broker is a module of this crate

**Status:** proposed · follows from the operator's order of 2026-12-19
**Paths:** orbit `crates/orbit-runtime/src/host/plugin/broker/peer.rs::PeerAnchor`
**Principles:** CP-6: the anchor is the sandbox, so the two are one subject.

### Context

The order names the broker as part of the port into `cw-sandbox`. The broker authenticates a peer against the sandbox the caller started: a `bwrap` pid namespace or a `sandbox-exec` process.

### Decision

`cw_sandbox::broker`, with `cw_sandbox::process` under it. The alternative is a sibling crate, `cw-broker`, which a tool could take without the backends. It would still need the process-identity code and the knowledge of how each wrapper starts its child, so it would depend on this crate or copy from it.

### Consequences

- The broker carries bytes, so it adds no serialization dependency to the crate.
- Cost: a tool that wants only the socket pulls in the backends' code as well.

## The crate ships no path list

**Status:** open · recommended: none in the port
**Paths:** orbit `crates/orbit-exec/src/credential_paths.rs`, `crates/orbit-exec/src/linux_landlock/host.rs`
**Principles:** CP-7 over CP-4: lists are specifics and stay at the edge, though a second adopter will repeat the runtime table.

### Context

Orbit keeps three kinds of list: credential locations every backend hides, one state directory per supported tool, and the system paths a program needs to start (`RUNTIME_DIRS`, `RUNTIME_FILES`, `RESOLVER_FILES`, `TRUST_DIRS`). The first two are judgments about Orbit's threats and tools. The third is a judgment about Linux distributions, and a deny-by-default sandbox that lacks it starts nothing.

### Options

- **None (recommended).** Every list stays in Orbit and reaches the crate as arguments. The crate's example names the few paths its own child needs.
- **Ship the runtime table** as an opt-in constant. Callers get a working deny-by-default sandbox sooner. Each edit to the table is a contract change, and it already holds one entry (`/etc/gitconfig`) that is a tool's file.
- **Ship the credential list too**, opt-in. A caller cannot forget a path, and the kit takes on a security list it must keep current for every user.

### Consequence of the recommendation

Cost: a second adopter writes its own runtime table. That is the signal to revisit this entry, with two tables to compare.

## One release per stage, proved before it is published

**Status:** open · recommended: four releases, each after Orbit's draft switch is green against the candidate
**Paths:** orbit `deny.toml` (`[sources]`), orbit `Cargo.toml`
**Principles:** CP-5 over CP-4: a published version cannot be recalled, so the proof comes first and costs a temporary git pin per stage.

### Context

A release is the operator's act and cannot be undone. Kit adopters pin exact crates.io versions, and Orbit's `deny.toml` refuses any other source. The risk in publishing first is a surface Orbit turns out not to fit, fixed only by another release.

### Options

- **Per stage, proved first (recommended).** Orbit's switch is opened as a draft pinned to the candidate commit by git revision, with the source allowed on that branch only. When Orbit's gates pass and both reviews are in, the operator publishes that commit, and the draft is re-pinned to the version and lands. Four releases, `0.1.0` to `0.4.0`.
- **One release at the end.** The crate is finished on `agent-main` and Orbit switches in one change. One release act, and one very large switch on the code every agent run depends on.
- **Two releases**: Landlock with the broker, then both compilers. Half the release acts, and each carries two trust-boundary changes.
- **Land git pins.** Orbit's `agent-main` depends on a git revision between releases. No waiting on a release, and it needs a standing exception in `deny.toml` and breaks the rule every other adopter follows.

### Consequence of the recommendation

Cost: four release acts from the operator, and each stage waits on one between its reviews and its landing.

## The glob grammar has two definitions, held equal by a test

**Status:** open · recommended: the crate carries its own copy; a parity test in Orbit fails when they differ
**Paths:** orbit `crates/orbit-types/src/policy/glob.rs::compile_glob_regex`
**Principles:** CP-4 over CP-3: two definitions of sixty lines, guarded by a test, instead of a new crate to hold one.

### Context

The rule clauses must parse a rule: find its literal prefix, tell a subtree from a wildcard, expand it against the filesystem. That needs the translation from `**`, `*` and `?` to a regular expression. Orbit's translation lives in `orbit-types` and is also used by `orbit-config`, `orbit-store`, `orbit-engine` and `orbit-tools`, for more than sandboxing. If the sandbox and the rest of Orbit ever read a rule differently, a path one allows the other denies.

### Options

- **Copy with a parity test (recommended).** The crate has the translation in `rules`. Orbit's switch adds a test that runs a corpus of rules through both and compares the compiled expressions.
- **A small crate of its own**, `cw-glob`, that both `cw-sandbox` and `orbit-types` depend on. One definition. It is one more kit crate and release for sixty lines, and it puts a kit dependency into Orbit's base types.
- **`orbit-types` depends on `cw-sandbox`.** One definition, and Orbit's base types pull in `libc`, `cw-fs` and `cw-supervise`.

### Consequence of the recommendation

Cost: a grammar change must be made twice, in two repositories, and the parity test is red between the two.

## ORB-18147 is superseded by the staged tasks

**Status:** proposed
**Principles:** CP-3: one set of tasks describes the port.

### Context

ORB-18147, in `someday`, asked for the sandbox core as one crate build, read at an older Orbit commit, with supervision in scope. A later comment on it moved supervision to `cw-supervise`. It did not cover the broker, and one task cannot hold four releases.

### Decision

The tasks in the [design, section 6.3](2_design.md#63-tasks-to-file-in-order) replace it. It is closed as superseded by the last of them, once the first has been filed, with a pointer to this folder. Its two requirements carry over unchanged: port, do not redesign, and prove it with byte-identical goldens. The alternative is to rescope it as the stage 1 task, which keeps one old id and leaves its description contradicting its scope.

### Consequences

- Cost: readers who reach the port through ORB-18147 or the archived ORB-18146 follow one more pointer.

## Task References

- ORB-38893: the epic for the port.
- ORB-38894: writes this design.
- ORB-18147: the earlier port task, superseded.
- ORB-18146: its archived Orbit-side counterpart, which asked for the switch proved by goldens.
