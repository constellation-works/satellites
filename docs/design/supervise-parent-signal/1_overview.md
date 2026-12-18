---
title: Supervise parent signal — Overview
owner: claude
created_date: 2026-11-30
updated_date: 2026-12-17
status: Accepted
feature: supervise-parent-signal
doc_role: overview
stage: built
summary: cw-supervise attempts to stop a child's group when its own process is told to stop and continues a stopped child at the polite stop; a pending leader can remain with its process-lifetime collector after the run ends.
---

# Supervise parent signal — Overview

The operator approved this design on 2026-11-30. `cw-supervise` runs a child in its own process group and stops that group at a deadline or when it holds a stop signal sent to the supervising program. It attempts a final sweep and bounded reap, drains output for a bounded time, then lets a held signal end the program when the last run finishes. This does not always verify cleanup: a leader still pending after the wait is handed to a process-lifetime collector, and the signal can end the process before that collector reaps it. The polite stop also continues stopped children so they can handle `SIGTERM`. The [design](2_design.md) holds the rules and the [decisions](4_decisions.md) the choices behind them.

## 1. Motivation

| Observed before implementation | Cause |
| --- | --- |
| A program on the kit that is interrupted at the terminal, or sent `SIGTERM`, ends at once and its child keeps running | The child leads its own group, so the terminal's signal reaches the program alone. The default action ends the program before any cleanup runs |
| For a commit, the child left behind goes on to commit whatever is staged when its hook returns | The same. One tool's own supervisor was written to prevent exactly this |
| A stopped child is sent `SIGTERM` at the deadline and cannot act on it. It is killed after the grace with no chance to clean up | A stopped process handles no signal but `SIGKILL` until it is continued, and the kit sends no `SIGCONT`. Checked on macOS on 2026-11-30 |

[STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R12 requires the polite-then-forced stop on a timeout, a cancellation or a parent signal. The kit covers deadlines and held parent signals.

One tool, nebula, runs `git` on a supervisor of its own that covers both gaps. It cannot move to the kit's until the kit does too ([cw-git design, section 9](../cw-git/2_design.md#9-adoption)).

## 2. Core Concepts

- **Stop signal.** `SIGINT`, `SIGTERM` or `SIGHUP` sent to the program: an interrupt from the terminal, a stop request, a closed terminal.
- **Held.** While a run is live, a stop signal is recorded instead of ending the program. Only a signal still at its default action is held. A signal the program ignores or handles itself is left alone. The last run restores the prior actions after its bounded reap attempt and output drain; a transferred child does not extend the hold.
- **Interrupted.** How a run ends when a held signal arrives. The group gets the deadline stop sequence and a final sweep and reap attempt. `Outcome::swept` reports whether the final sweep condition was met, while `End::Interrupted` alone does not promise that the leader was reaped. Even a successful group signal may not prove every member is gone.
- **Late collection.** A leader still pending after the bounded reap is owned by a shared worker, which polls it without sending further signals. The worker can remain idle after a run and stops when the supervising process exits.
- **Delivered again.** When the last live run has ended, the previous action is back and the signal is sent again. With the default action unblocked, the program ends with that signal as if it had never been held.

## 3. At a Glance

| Concern | Where |
| --- | --- |
| Holding and delivering the signals | [`signal/`](../../../crates/cw-supervise/src/signal/) |
| Noticing one during a run | [`crates/cw-supervise/src/run/supervise.rs`](../../../crates/cw-supervise/src/run/supervise.rs) |
| `SIGCONT` with the polite stop | [`crates/cw-supervise/src/run/group.rs`](../../../crates/cw-supervise/src/run/group.rs) |
| The new way a run ends | [`crates/cw-supervise/src/run/outcome.rs`](../../../crates/cw-supervise/src/run/outcome.rs) |

## 4. Who takes it

Every program that runs a child through `cw-supervise` takes both changes when it moves its kit pin, with no code of its own beyond one new case where it reads how a run ended. nebula can then replace its supervisor with the kit's.
