---
title: cw-supervise — Overview
owner: claude
created_date: 2026-12-08
updated_date: 2026-12-20
status: Accepted
feature: cw-supervise
doc_role: overview
stage: built
summary: Why a small satellites crate runs child processes within bounds - one runner in place of the two small ones scribe and orbit-office each wrote, taking the safer behaviour wherever they differed, with the caller unable to get the isolation wrong - and what it deliberately leaves to Orbit's own supervisor and to cw-sandbox.
---

# cw-supervise — Overview

`cw-supervise` runs a child process in its own process group with a required deadline, polite and forced stop attempts, a final group-sweep attempt for a spawned child, and capped output. A pre-spawn interruption or error has no group to sweep; an attempted sweep may remain unverified. This folder is satellites' own design for the crate as a whole: the problem it solved, what it is for and not for, how it behaves and why, and what changed since it was scoped. The [crate README](../../../crates/cw-supervise/README.md) is the reference for calls and guarantees. The [design](2_design.md) holds the behaviour and the reasoning; the [decisions](4_decisions.md) the choices.

It carries over the still-live content of the umbrella's scope at `docs/design/cw-supervise/1_scope.md` (constellation repository, pinned at `0651d3d`), which is history. Where it differs from the code, the code and this folder win; [design, section 6](2_design.md#6-what-superseded-the-scope) lists the differences. Stop signals held while a child runs, and `SIGCONT` with the polite stop, have their own design: [supervise-parent-signal](../supervise-parent-signal/1_overview.md). Figures below were measured on 2026-11-21 at the then-current heads of scribe, orbit-office and Orbit, and are the evidence for the decisions, not a description of today's programs.

## 1. Problem

Two tools had each written the same runner, and a third supervisor existed in Orbit.

- **Two tools wrote the same runner.** Both run a child in its own process group with a deadline, `SIGTERM` then `SIGKILL` to the group, a sweep on every path and capped output, as [STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R11 to §R15 require. scribe's was about 240 lines with three callers (the model calls and the Orbit task search); orbit-office's was 517 lines with about ten callers (git, gh, ffmpeg, pdftotext, uv, the Orbit callbacks).
- **Each had defects the other did not.**

  | Tool | Defect |
  | --- | --- |
  | scribe | Trusted the caller to set the process group: a caller that forgot got a group kill that silently failed, and on timeout the wait then blocked for ever |
  | scribe | Turned "a pipe is still held after the sweep" into empty output not marked truncated, and treated an interrupted read as end of file |
  | scribe | Reported a spawn failure as a string, so a caller could not tell "not installed" from any other failure |
  | orbit-office | Declared `kill` and `waitid` by hand, with flag values hard-coded for Linux and macOS and a guessed `siginfo` layout |
  | orbit-office | Returned no output at all on a timeout or an output overflow from its capturing calls, and dropped the exit status when a pipe was still held |
  | orbit-office | Gave a child that handles `SIGTERM` 200 ms and always waited all of it, because its probe counted the exited leader as alive |
  | orbit-office | Could not give a child input |

- **Neither was tested where it was weakest.** scribe had no test for the stderr cap, a held pipe, an input larger than a pipe buffer or the panic path. orbit-office had none for a child that ignores `SIGTERM`, a background grandchild after a clean exit, or a spawn failure.
- **The Rust CLI template had neither runner.** It started no child process, so the next CLI made from it that did would have written a third copy.

Orbit has a third supervisor, `orbit-common/src/process/`, 5,377 lines without tests and about 65 files of callers. It also tracks descendants that leave the group and handles stopped ones, which neither small runner did.

## 2. Goal

- scribe and orbit-office run children through one crate, and each loses its own runner.
- Wherever the two differed, the crate has the safer behaviour, and each defect above has a test that fails without the fix.
- A caller cannot get the isolation wrong: the crate sets the group and the stdio, not the caller.

### Non-goals

- **Replacing Orbit's supervisor.** It is twenty times the size, has 65 call sites and handles cases this crate does not. Orbit keeps it, and it stays the reference if a consumer needs more.
- **Descendants that leave the group** (`setsid`, daemonizing). Neither small runner handled them and no caller had hit one. The crate documents the limit and reports a pipe such a process still holds. (Stopped members of the group are handled since the parent-signal work; see the [design](2_design.md#4-the-limits).)
- **A sandbox.** That is `cw-sandbox` ([process-sandbox](../process-sandbox/1_overview.md)), the approved port of Orbit's sandbox code, now in its building stage. Supervision stays a separate crate for caller-owned confined workloads: `cw-sandbox` compiles and attaches the confinement, does not run or supervise the caller's child, and the caller hands its confined command to this crate or to its own runner. Its internally supervised children are the macOS Seatbelt and Linux Bubblewrap capability probes' trials — `/usr/bin/true` under a permissive profile through `sandbox-exec` for Seatbelt, and `/bin/true` under the read-only host start through the trusted `bwrap` wrapper for Bubblewrap (whose probe also asks that wrapper with `--help` and `--version` through this crate) — which `cw-sandbox` runs through this crate with a truncation cap on each stream, 64 KiB for Seatbelt and 256 KiB for Bubblewrap (the prefix is kept and the rest drained and discarded, so a child runs on to its exit or deadline), and classifies by exit, deadline or interruption; those trials are the crate's own, not caller workloads.
- **Async.** All three supervisors were synchronous on std threads.
- **Terminal children.** scribe's tmux popup needs the foreground group and no budget, and deliberately does not use a runner.
- **Windows.** The crate refuses there: every run returns `Error::Unsupported`. A fallback that killed only the direct child would leave a caller believing a group was swept.

## 3. At a Glance

| Concern | Where |
| --- | --- |
| The builder and what it returns | [`crates/cw-supervise/src/run/`](../../../crates/cw-supervise/src/run/) |
| The environment helper | [`crates/cw-supervise/src/env/`](../../../crates/cw-supervise/src/env/) |
| Stop signals held while a run is live | [`crates/cw-supervise/src/signal/`](../../../crates/cw-supervise/src/signal/), designed in [supervise-parent-signal](../supervise-parent-signal/1_overview.md) |
| What a run fails with | [`crates/cw-supervise/src/error/`](../../../crates/cw-supervise/src/error/) |

## 4. Who takes it

The crate stands alone (it depends on no other kit crate) and `cw-git` builds on it. Each tool depends on a pinned commit of this repository until the operator publishes a version.

- **scribe** deletes its runner (about 200 lines) and keeps its lists of environment names; its callers stop setting the group and stdio themselves.
- **orbit-office** deletes its runner (517 lines); its capturing calls gain the output they used to drop on a timeout. Its own design docs record the change.
- **The Rust CLI template** takes only the rule "only this module may start a process"; a copy adds the dependency when it starts its first child.
- **nebula** and **orbit-research** each had a supervisor too and were not in the original scope. nebula can replace its git supervisor with this one now that held stop signals and `SIGCONT` are in the crate ([cw-git design, section 9](../cw-git/2_design.md#9-adoption)); whether it has is nebula's record.
- **Orbit** keeps its own.

Adoption is each tool's own record and task; this repository does not track which has landed.

## 5. Risks that still hold

- **A public crate carries semver from its first release.** The surface is one builder, a few result types and one helper. Releases are the operator's.
- **A security-relevant behaviour moves on adoption.** Each adoption proves, by the tool's existing tests plus the crate's, that a timed-out child and its descendants are gone and that no variable outside the list reaches the child.
- **Truncate keeps a child running to its deadline.** A caller that wants the run to report an output-limit end when the cap is crossed chooses `Cap::kill`; it requests a final group sweep, whose cleanup result is available as `Outcome::swept`. A cap crossed while a timed-out run is being cleaned up does not change the result: it stays `TimedOut`, with the capped, truncated prefix.
