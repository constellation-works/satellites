---
title: Supervise parent signal — Design
owner: claude
created_date: 2026-11-30
updated_date: 2026-12-17
status: Accepted
feature: supervise-parent-signal
doc_role: design
summary: How cw-supervise holds a stop signal, attempts group cleanup, ends a run as interrupted and restores signals, and why it sends SIGCONT with the polite stop.
---

# Supervise parent signal — Design

Approved by the operator on 2026-11-30 and implemented in `cw-supervise`. The reasons are in the [overview](1_overview.md), and the choices in the [decisions](4_decisions.md). Sections 1 to 3 apply the rules used by nebula's supervisor on 2026-11-30 (`nebula-core/src/git/forward.rs` and `supervise.rs`) to the kit.

## 1. Holding a stop signal

The stop signals are `SIGINT`, `SIGTERM` and `SIGHUP`.

| Rule | Detail |
| --- | --- |
| Held only while a run is live | From before spawning through the normal spawned path's final sweep attempt, bounded reap and output drain. A pre-spawn interruption has no child to clean up; after a post-spawn I/O setup failure the group guard attempts sweep and reap without the normal reader drain. The last run restores the previous actions. A leader still pending after the reap attempt is transferred to the shared collector; this does not extend the hold. With no run live the signal actions are restored, although the collector worker can remain idle or own a pending child. |
| Only a default action is taken over | A signal the program ignores stays ignored, so `nohup` works. A signal the program handles stays the program's |
| The handler records and returns | One store to an atomic: the number of the signal. Nothing else is safe inside a handler, and nothing else is done |
| Watching runs check it | The loop that watches a run looks at the record on each pass, with each requested wait capped at 20 ms (`POLL_MAX`); elapsed time between checks can be longer because of exit probes, waits after a channel disconnect, and OS scheduling |
| The old action comes back | When the last live run ends, each signal's previous action is put back, on every path including a panic ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R4) |
| The signal is delivered again | After the old action is back, the crate sends the recorded signal to its own process. At its default, that ends the program with the signal's own status. See the [handoff boundary](4_decisions.md#signal-restoration-at-the-last-run-boundary) for a handler already dispatched on another thread |

A program need not ask for any of this. There is no switch to turn it off: a program that wants to handle these signals itself installs its handler before it runs a child, and is then left alone.

## 2. What a run does

When the watch loop sees a held signal:

1. The watch loop sees the held signal. The supervisor attempts the polite stop on the group (section 4), then waits up to the grace, ending early if the leader exits.
2. The supervisor attempts a final `SIGKILL` sweep and waits up to 2 s for the leader, then, unless `ECHILD` already showed the leader was reaped elsewhere, makes a nonblocking reap attempt. If the leader is still pending, its `Child` handle is transferred to the shared collector, which polls for exit without sending further signals. `Outcome::swept` records whether the final sweep condition was met (section 3).
3. Output readers drain for up to 2 s. Only after this drain does the run finish its signal hold. When the last run finishes, the supervisor restores the previous signal actions and sends the recorded signal to its own process (section 1).
4. If the supervising process continues (for example, because another run remains live or the signal is blocked), `run` returns `End::Interrupted` with the captured output. That outcome reports why the run stopped, not whether cleanup was verified. At the last-run boundary the signal can be re-delivered before the collector has reaped a pending leader; if the default action ends the supervising process, `run` does not return and collection ends with the process.

A run that starts while a signal is already recorded spawns nothing and ends as `End::Interrupted` at once. Otherwise a program that runs several children in a row would start the next one after being told to stop.

If the watcher instead finishes for an exit, output limit or timeout and a signal is first noticed when the hold finishes, that signal changes the outcome to `Interrupted` after the sweep, reap attempt and drain. Exit and output limit do not trigger the polite stop; a timeout already did. Thus `Interrupted` alone does not show that a polite stop occurred.

```rust
pub enum End {
    Exited(ExitStatus),
    TimedOut,
    OutputLimit,
    /// The program received a held stop signal. The watcher may have
    /// triggered a polite stop, the signal may have been noticed during
    /// cleanup, or it may have prevented the child from starting.
    Interrupted(StopSignal),
}

/// The signal that told the program to stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopSignal {
    Interrupt, // SIGINT
    Terminate, // SIGTERM
    Hangup,    // SIGHUP
}

impl StopSignal {
    /// The conventional name: `"SIGINT"`, `"SIGTERM"`, `"SIGHUP"`.
    pub fn name(self) -> &'static str;
}
```

## 3. What a caller sees

With the default action unblocked, the supervisor re-delivers the signal at the last-run boundary, so the process normally ends before `run` can return. The shell sees it ended by the signal, but that does not prove the leader was reaped. If `run` does return, `Outcome::swept` is also `true` when a held signal prevented spawn: no group needed cleanup. For a spawned group, `true` means the leader was reaped and cleanup was verified for the platform. On Linux, the final group signal reached the group (or the signal found no group and the leader had already exited), and a successful group signal does not prove every member is gone: a member this process may not signal can remain. On macOS the kernel's member list showed only the exited leader within the 2 s wait; the signal result did not decide.

A caller can see `End::Interrupted` while another run is live, while the signal is blocked, or while another thread is receiving the process-directed signal. It treats that outcome as a failed run without retrying. `End::Interrupted` does not prove the group is gone or the leader was reaped; callers that need the final sweep result inspect `Outcome::swept`, whose `true` value, on Linux, still does not guarantee every group member is gone. On macOS it means the kernel's member list showed no other member within the wait. On both platforms a descendant that left the group is not seen. A pending leader may remain collector-owned after the run returns. If re-delivery ends the process before collection finishes, the worker stops with the process and cannot complete that reap.

`End` gains a variant, so a program that matches on it without a wildcard stops compiling when it moves its pin. That is meant: each program decides what an interrupted run is in its own terms. `cw-git` maps it to an `Interrupted` error of its own.

## 4. The polite stop continues a stopped child

At the polite stop, the supervisor attempts `SIGTERM` and then `SIGCONT` on the group.

A stopped process can handle `SIGTERM` once it is continued. A child can be stopped by job control when a hook reads the terminal from its own process group and receives `SIGTTIN`. With `SIGCONT` after `SIGTERM`, it wakes with the stop request pending and can handle it within the grace.

This applies to every polite stop: when the watcher sees a deadline or held signal. A child that is not stopped is unaffected, unless it handles `SIGCONT` itself. There is no option for it.

## 5. More than one run, and other handlers

- **Concurrent runs.** A count of live runs sits under one mutex. The first run takes the signals over; the last gives them back and re-delivers a recorded signal. Normal spawned runs finish their bounded reap and output drain before releasing the hold. A pre-spawn interruption has no cleanup, while a post-spawn I/O setup failure uses the group guard without the normal reader drain. A collector-owned pending leader can outlive this boundary.
- **A program with its own handler.** Not taken over, and the crate's runs are not stopped by the signal. Such a program stops its children by its own means; the crate adds nothing for it. No program on the kit installs one today.
- **A signal with no run live.** The previous signal actions have been restored, so the program's own action applies. The process-lifetime collector may still be idle or polling a pending leader from an earlier run.
- **A handler the program installs while a run is live.** Putting the old action back would replace it. A program must set its signal handling before it runs children, which the crate's documentation will say.
- **The mutex is never held across a wait.** It guards the count and the swap of actions only (STD-03 §R1).

## 6. Where the code goes, and `unsafe`

A new module `signal/` in `cw-supervise` owns the three signals: taking over, the record, giving back, delivering again. The run asks it two things: hold, and is one pending.

Taking over a signal uses `sigaction`. The production `unsafe` is in `signal/action.rs`, with one `libc` call in each block and a safety comment. The query reads the action from the output buffer only after `sigaction` succeeds. The handler does one atomic store.

The alternative is the `signal-hook` crate, which offers a safe call to set a flag on a signal. It does not fit the rules of section 1. Its documentation says its handler stays installed once registered and that the default action is not restored, and it has no call that tells whether a signal was ignored before, so a `nohup` program would be stopped by a signal it was told to ignore. The [decisions](4_decisions.md#the-kits-first-unsafe-code-in-one-module) record the choice, which the operator approved.

## 7. What the kit then covers of nebula's supervisor

| nebula's supervisor does | With this design |
| --- | --- |
| Holds `SIGINT`, `SIGTERM`, `SIGHUP` while git runs, attempts the group stop, ends with the signal | Covered, by the same rules |
| `SIGCONT` with `SIGTERM` | Covered |
| Own group, deadline, grace, final sweep attempt for a spawned group, bounded reap or collector handoff, capped output | Already covered |
| A run that starts with a signal pending does not spawn | Covered |

Stays in nebula: its repository discovery, its deadlines and its 5 s grace as values it passes, its test seam for a short deadline, and the words it prints for an interrupted run.

## 8. Changes in this repository

- `crates/cw-supervise/src/signal/`, new; `run/supervise.rs`, `run/group.rs` and `run/outcome.rs`, changed.
- `ARCHITECTURE.md`: the module's row. `README.md` of the crate and its `lib.rs` docs: the guarantee, the precondition of section 5, the changed limit on stopped children, and "no `unsafe`" replaced by where the `unsafe` is.
- `Cargo.toml`: `libc` as a direct dependency of `cw-supervise`, on Linux and macOS.

## 9. Verification

Each case runs the code under test in a helper process the test starts, because the signal ends that process. The test waits in-process with a deadline (STD-03 §R17).

- `SIGTERM`, `SIGINT` and `SIGHUP`, each sent to the helper while its child runs: the child and a grandchild in its group are gone, and the helper was ended by that signal.
- The helper started with `SIGHUP` ignored: the child runs to its end, and the helper exits normally.
- The helper with its own handler for `SIGTERM`: the handler runs, the action is still the helper's after the run, and the child is not stopped by the crate.
- Two runs live on two threads: both groups are gone before the helper ends, and it ends by the signal once.
- A second run started after a signal was recorded, with the signal blocked on the calling thread so the helper lives to make it: no child is spawned, and the run ends `Interrupted`.
- After a run with no signal, the three actions are what they were before it.
- A child that is stopped when the deadline passes, with a `SIGTERM` handler that writes a marker: the marker is written and the child has exited within the grace.
- Every existing test passes unchanged.

## 10. Limits

- **`SIGKILL` and a crash of the program still leave the child running.** Nothing in the program can act on either.
- **`SIGQUIT` is not held.** It asks for a core dump, and the program gives one at once.
- **A second signal does not shorten the grace.** The stop takes at most the grace the program set.
- **The signal is noticed at the next look, whose requested wait is capped at 20 ms; elapsed response time can be longer because of execution and scheduling.**
- **A child that left its group with `setsid` is not stopped**, as today.
- **A program that handles the stop signals itself gets no help** (section 5). A way to cancel a run from the program's own code is not in this design, because no program on the kit needs one yet.
- **The process-wide record and count are global state in a library.** They are the smallest state the rules need, and they are idle unless a run is live.
- **The collector is process-lifetime state.** One worker can remain idle after runs finish. A leader not collected by the bounded reap is kept in a slot and polled without further signals; it keeps that slot until collected. Process exit ends the worker, so a pending leader may never be reaped by this crate.
