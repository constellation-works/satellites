---
title: cw-supervise — Decisions
owner: claude
created_date: 2026-12-08
updated_date: 2026-12-24
status: Accepted
feature: cw-supervise
doc_role: decisions
summary: The choices behind cw-supervise - a small crate rather than a port of Orbit's supervisor, the name, cw-sandbox left alone, refusing on Windows, adoption order, timeouts as outcomes, the crate setting the group, no built-in allow-list, and a separate way in for a run another thread can stop.
---

# cw-supervise — Decisions

The operator approved the first five entries in the umbrella's scope on 2026-11-21, each with a recommendation, and the next three are decisions that scope recorded as made in its own text. All are built. This file summarises each choice and its reason; the questions as put, the recommendations and the operator's own words stay in the umbrella scope (`docs/design/cw-supervise/1_scope.md`, section "Settled by Daniel", constellation repository, pinned at `0651d3d`) and are not copied here. The [design](2_design.md) says what the code does. The later choices about held stop signals are in [supervise-parent-signal](../supervise-parent-signal/4_decisions.md).

## A small crate, not a port of Orbit's supervisor

**Recorded:** 2026-11 · approved 2026-11-21

### Context

Orbit's supervisor was 5,377 lines when the scope measured it on 2026-11-21, tied to Orbit's error and identity types. A port would be the stronger code and would also serve a future sandbox, at many times the work. Its natural consumer is Orbit, whose switch onto a satellites crate was parked once.

### Decision

A new small crate sized for what scribe and orbit-office need. A port would bring a large amount of Orbit-specific code to callers that need a small part of it.

### Consequences

- Orbit keeps its own supervisor and is a reference, not a consumer.
- What the small crate does not handle (descendants that leave the group) is documented as a limit.

## The name is `cw-supervise`

**Recorded:** 2026-11 · approved 2026-11-21

### Decision

`cw-supervise`, after the then-planned `cw-sandbox`, in the `cw-` family the kit uses.

## cw-sandbox is not rescoped

**Recorded:** 2026-11 · approved 2026-11-21

### Decision

At the time, the `cw-sandbox` task (ORB-18147) was in `someday`; its original scope put Orbit's supervision alongside the sandbox. It was not rescoped by this crate; a comment on it said it should build on this crate when taken up. ORB-18147 was later closed as superseded by the approved [process-sandbox](../process-sandbox/1_overview.md) port when that port's first task was filed, and the port is now in its building stage. Supervision stays a separate crate there too: the caller hands the confined command to this crate or to its own runner.

## The crate refuses on Windows

**Recorded:** 2026-11 · approved 2026-11-21

### Context

scribe's runner fell back, on Windows, to killing only the direct child.

### Decision

Every run returns `Error::Unsupported` on a platform other than Linux and macOS, with no weaker fallback. Both tools run on Linux, macOS and WSL2. Refusing means no caller believes a group was swept.

## Adoption order

**Recorded:** 2026-11 · approved 2026-11-21

### Decision

scribe after its SQLite phases land, orbit-office whenever it is taken up; neither blocks the crate. Each adoption is a task in that tool's own workspace. Each tool depends on a pinned commit of this repository until a version is published.

## Timeout and overflow are outcomes, not errors

**Recorded:** 2026-11 · stated in the scope

### Decision

An `Err` is only a child that could not be started or supervised, a child whose exit status could not be collected after it exited on its own, or an unsupported platform. A timeout, an output overflow and an interruption are outcomes that carry what was captured, because orbit-office's script runner already kept the log of a child that timed out and its capturing calls lost it. An `Err` after the child started carries no captures (see the [design](2_design.md), section 2).

## The crate sets the group

**Recorded:** 2026-11 · stated in the scope

### Decision

The crate sets the process group and the stdio on the caller's command. scribe's hang on timeout existed only because the caller could forget.

## No built-in allow-list

**Recorded:** 2026-11 · stated in the scope

### Decision

`env::allow` is mechanism with no list of its own. The seven hand-written lists shared only `PATH` and `HOME`, and which names a child gets is each tool's decision under [STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10 and §R11.

## Late leader collection

### Decision

Waive only the before-return timing in STD-03@3 §R13 for cw-supervise leaders still pending after the bounded final wait. The guard attempts the group and leader sweep before returning on every path. It waits up to two seconds after the final kill attempt and always tries a nonblocking reap unless collection elsewhere is known. When that wait yields neither status nor `ECHILD`, the caller may return before collection. This includes an inconclusive wait error. The separate reader drain retains its own two-second bound.

### Consequences

STD-03@3 §R22 rules out waiting indefinitely for a delayed or refused kill. One shared worker retains and polls each late child until collection, `ECHILD` or supervisor process exit. It never signals. Reserving one of 64 slots before spawning bounds both outstanding ownership and scan work, even when no child exits. This ceiling suits command-line callers and avoids a new thread per timeout. A full pool refuses the run before spawn. Pending cleanup cannot yield a verified sweep or a clean exit.

## A stoppable run is a separate way in

**Recorded:** 2026-12-24 · approved by the g-27 colonel under the operator's grant of 2026-12-23

### Context

Scribe's worker has to stop one provider call when summaries are switched off, and carry on for another provider. The only way was `SIGTERM` to its own process, which ends the worker too.

### Decision

`Run::stoppable` returns the run with its handle, and that run returns `Finish`: `Ended(Outcome)` or `Stopped(Stopped)`. `End` gets no new case. `Finish` is exhaustive, because a run came to an end of its own or was stopped; `Stopped` is `#[non_exhaustive]`.

### Consequences

- No caller of `Run::run` changes. A new case in `End` would have broken every match on it, most of them in programs that never stop a run.
- A caller that asks for a handle has to handle the stopped case; one that does not cannot meet it.
- An accepted stop gives up the exit status, also when the child exited by itself at that moment. The caller was told that the stop was in time, and two answers that disagree would be worse.
- Left out: a condition the run checks by itself, a reason text, and one handle for several runs.
