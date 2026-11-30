---
title: Supervise parent signal — Design
owner: claude
created_date: 2026-11-30
updated_date: 2026-11-30
status: Accepted
feature: supervise-parent-signal
doc_role: design
summary: How cw-supervise holds a stop signal while a child runs, stops the group, ends the run as interrupted and delivers the signal again, and why it sends SIGCONT with the polite stop.
---

# Supervise parent signal — Design

Approved by the operator on 2026-11-30, not built. The reasons are in the [overview](1_overview.md), and the choices in the [decisions](4_decisions.md). The rules of sections 1 to 3 are the ones nebula's supervisor runs today (`nebula-core/src/git/forward.rs` and `supervise.rs`, read on 2026-11-30), restated for the kit.

## 1. Holding a stop signal

The stop signals are `SIGINT`, `SIGTERM` and `SIGHUP`.

| Rule | Detail |
| --- | --- |
| Held only while a run is live | From before the child is spawned until its group has been swept and its leader reaped. With no run live, the crate has changed nothing |
| Only a default action is taken over | A signal the program ignores stays ignored, so `nohup` works. A signal the program handles stays the program's |
| The handler records and returns | One store to an atomic: the number of the signal. Nothing else is safe inside a handler, and nothing else is done |
| Every live run sees it | The loop that watches a run looks at the record on each pass, at most 20 ms apart |
| The old action comes back | When the last live run ends, each signal's previous action is put back, on every path including a panic ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R4) |
| The signal is delivered again | After the old action is back, the crate sends the recorded signal to its own process. At its default, that ends the program with the signal's own status |

A program need not ask for any of this. There is no switch to turn it off: a program that wants to handle these signals itself installs its handler before it runs a child, and is then left alone.

## 2. What a run does

When the watch loop sees a held signal:

1. It stops the group exactly as at the deadline: the polite stop (section 4), up to the grace, `SIGKILL` to the group, the reap.
2. The run ends as `End::Interrupted`, with what was captured.
3. When no other run is live, the signal is delivered again (section 1).

A run that starts while a signal is already recorded spawns nothing and ends as `End::Interrupted` at once. Otherwise a program that runs several children in a row would start the next one after being told to stop.

```rust
pub enum End {
    Exited(ExitStatus),
    TimedOut,
    OutputLimit,
    /// The program was told to stop while the child ran. The group got the
    /// polite stop, the grace, then `SIGKILL`.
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

In the usual program, nothing: the signal is delivered again before `run` returns, and the program ends there, with the child's group already gone. The shell sees a program ended by the signal, as it would have without the kit.

A caller sees `End::Interrupted` only when the signal does not end the program at once: another run is still live on another thread, or the thread has the signal blocked. It treats it as a failed run that it must not retry.

`End` gains a variant, so a program that matches on it without a wildcard stops compiling when it moves its pin. That is meant: each program decides what an interrupted run is in its own terms. `cw-git` maps it to an `Interrupted` error of its own.

## 4. The polite stop continues a stopped child

At the polite stop, the group gets `SIGTERM` and then `SIGCONT`.

A stopped process acts on no signal but `SIGKILL` until it is continued. A child can be stopped without anyone meaning it: it leads a group that is not the terminal's, so a hook that reads the terminal is stopped by `SIGTTIN`. Today such a child sits out the grace and is killed with no chance to remove a lock file. With `SIGCONT` after `SIGTERM`, it wakes with the stop request pending and handles it.

This applies to every polite stop: at a deadline and on a held signal. A child that is not stopped is unaffected, unless it handles `SIGCONT` itself. There is no option for it.

## 5. More than one run, and other handlers

- **Concurrent runs.** A count of live runs sits under one mutex. The first run takes the signals over, the last gives them back. A held signal stops every live run, and is delivered once, after the last has ended.
- **A program with its own handler.** Not taken over, and the crate's runs are not stopped by the signal. Such a program stops its children by its own means; the crate adds nothing for it. No program on the kit installs one today.
- **A signal with no run live.** The crate has changed nothing, so the program's own action applies.
- **A handler the program installs while a run is live.** Putting the old action back would replace it. A program must set its signal handling before it runs children, which the crate's documentation will say.
- **The mutex is never held across a wait.** It guards the count and the swap of actions only (STD-03 §R1).

## 6. Where the code goes, and `unsafe`

A new module `signal/` in `cw-supervise` owns the three signals: taking over, the record, giving back, delivering again. The run asks it two things: hold, and is one pending.

Taking over a signal means calling `sigaction`, which Rust can only do through `unsafe`. No kit crate has any `unsafe` today, and `cw-supervise`'s README says so. This design puts the kit's first `unsafe` in `signal/`, in about five blocks, each a `sigaction` or `sigemptyset` call with its safety comment, through the `libc` crate, which is already in the lock file. The handler does one atomic store.

The alternative is the `signal-hook` crate, which offers a safe call to set a flag on a signal. It does not fit the rules of section 1. Its documentation says its handler stays installed once registered and that the default action is not restored, and it has no call that tells whether a signal was ignored before, so a `nohup` program would be stopped by a signal it was told to ignore. The [decisions](4_decisions.md#the-kits-first-unsafe-code-in-one-module) record the choice, which the operator approved.

## 7. What the kit then covers of nebula's supervisor

| nebula's supervisor does | With this design |
| --- | --- |
| Holds `SIGINT`, `SIGTERM`, `SIGHUP` while git runs, stops the group, ends with the signal | Covered, by the same rules |
| `SIGCONT` with `SIGTERM` | Covered |
| Own group, deadline, grace, sweep on every path, reap after the sweep, capped output | Already covered |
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
- **The signal is noticed at the next look, up to 20 ms later.**
- **A child that left its group with `setsid` is not stopped**, as today.
- **A program that handles the stop signals itself gets no help** (section 5). A way to cancel a run from the program's own code is not in this design, because no program on the kit needs one yet.
- **The process-wide record and count are global state in a library.** They are the smallest state the rules need, and they are idle unless a run is live.
