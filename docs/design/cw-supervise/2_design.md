---
title: cw-supervise — Design
owner: claude
created_date: 2026-12-08
updated_date: 2026-12-25
status: Accepted
feature: cw-supervise
doc_role: design
summary: What cw-supervise does today and why - the single call, the behaviour chosen where scribe's and orbit-office's runners differed, the environment helper, the limits, and what changed since the original scope.
---

# cw-supervise — Design

The reasons are in the [overview](1_overview.md), and the choices in the [decisions](4_decisions.md). The [README](../../../crates/cw-supervise/README.md) is the reference for the calls and guarantees. Held stop signals, the `Interrupted` outcome and `SIGCONT` with the polite stop are designed in [supervise-parent-signal](../supervise-parent-signal/2_design.md) and only referred to here.

## 1. The crate

`crates/cw-supervise` in this repository. Synchronous, on standard-library threads. It depends on `thiserror`, on `rustix` for process and group calls, and on `libc`. The `libc` boundaries are `src/signal/` for signal actions and masks and `src/run/group/darwin.rs` for macOS group membership. Linux and macOS only: on any other platform, Unix included, every run returns `Error::Unsupported`. It depends on no other kit crate.

## 2. One call

The caller builds a `std::process::Command` as before: program, arguments, environment, working directory and inherited descriptors stay the caller's. Two tools passed a descriptor to their Orbit callback child, so the crate closes nothing. The crate sets the process group and all three stdio handles on that command.

```rust
let outcome = Run::new(command, deadline)       // the deadline is not optional
    .stdin(prompt_bytes)                        // default: no input, the child reads EOF
    .stdout(Cap::truncate(1 << 20))             // or Cap::kill(n)
    .stderr(Cap::truncate(64 << 10))
    .grace(Duration::from_secs(1))              // default 1 s
    .run()?;                                    // Err: Spawn { program, source } | Unsupported
```

`.combined(Cap::kill(n))` captures both streams as one interleaved log instead, which orbit-office's script runner needed.

An `Outcome` holds the `End` (`Exited`, `TimedOut`, `OutputLimit` or `Interrupted`), the two `Captured` values (`bytes`, `truncated`, `complete`) and `swept`.

An `Err` is `Spawn` (the program and the `io::Error`) or `Unsupported`, and it carries no `Outcome`. `Spawn` is returned when a child cannot be started, its supervision cannot be set up (signal handling, pipes, threads, or collector capacity), or a required exit status cannot be collected. The status is needed when the child exited on its own with no deadline, held stop signal, or kill-cap overflow; collection may fail because another waiter reaped the leader, the wait failed, or the leader was not reaped within 2 s of the `SIGKILL` attempt, which may itself have been refused. A pre-spawn error or interruption has no group to sweep. After spawn the guard attempts a final sweep and bounded reap before returning an error; cleanup may remain unverified and a pending leader transfers to the collector. The error carries neither captures nor `swept`. On `TimedOut`, `OutputLimit` (including an exited leader with kill-cap overflow), or `Interrupted` the run does not need the status, so unverified or unreaped cleanup instead returns `Ok(Outcome)` with `swept: false` and the captures preserved.

Only `End::Exited` carries an `ExitStatus`. It is produced only when the leader exits on its own, with no deadline, held stop signal or kill-cap overflow. A pipe still held after the sweep does not change `End`, so `Exited` keeps the real status and the held stream is returned with `complete: false`. `TimedOut`, `OutputLimit` and `Interrupted` never carry a status. A timeout, an output overflow and an interruption are outcomes that carry what was captured, not `Err`s, because the stderr of a hung child is the diagnosis. On kill-cap overflow, the outcome follows what the watcher selects, not when the cap is crossed. `End::OutputLimit` is reported when the watcher receives the overflow notice before it selects a deadline. When the watcher selects the leader's own exit instead, the run falls back to the captures and also reports `End::OutputLimit` if any kill-capped stream is marked `truncated`, including a cap crossed during cleanup. A cap crossed, or a notice queued but not yet received, when the watcher selects the deadline does not change that choice (the reader marks the capture truncated and sends the notice in separate steps, so the watcher can select the deadline between them): the run keeps `End::TimedOut` and the captured prefix is marked `truncated`. A held stop signal observed before the final outcome takes precedence as `End::Interrupted` in every case. `Outcome::swept` reports whether cleanup was verified.

`Run::stoppable` splits a run into a `StoppableRun` and a `StopHandle`, made together so that a handle cannot reach another run. The two share one atomic state with three values: open, requested, closed. `StopHandle::stop` moves it from open to requested, and the run moves it from open to closed at the moment it has seen an end of its own, so exactly one of them wins: a request that was accepted makes the run return `Finish::Stopped` even if the watcher saw the child exit first, and any later request is told that it is too late. The watcher reads the state at each look, at most 20 ms apart, after the held stop signals: a real signal goes first. An accepted stop then takes the path of the deadline (polite stop, grace, sweep, reap, drain). Dropping the run closes the state, so a handle that outlives a failed or unused run is answered too.

A run without a handle is the same code with a type that has no value for an accepted stop, so `Run::run` cannot return one.

## 3. Behaviour, where the two runners differed

| Matter | The crate | From |
| --- | --- | --- |
| Process group and stdio | Set by the crate on the caller's command, so a caller cannot forget them | orbit-office |
| Input | Optional bytes, written from a thread; none by default. An input larger than a pipe buffer works | scribe |
| Past the cap | The caller chooses per stream: `Cap::truncate` keeps the prefix and keeps draining; `Cap::kill` keeps the prefix and attempts a final `SIGKILL` sweep. Both return the prefix. The run reports `End::OutputLimit` when the watcher receives the overflow notice before it selects a deadline, or, when the watcher selects the leader's own exit, from a truncated kill-capped capture; a watcher-selected deadline keeps `End::TimedOut` with a truncated capture even if the cap was crossed or its notice is unreceived; a held stop signal observed before the final outcome takes precedence as `End::Interrupted`. Check `Outcome::swept` to verify cleanup | both |
| Caps | Per stream, per call; neither tool had a per-call stderr cap | new |
| Grace after `SIGTERM` | 1 s by default, per call; wait at most the grace and end early if the leader exits. Then attempt the final `SIGKILL` sweep, wait up to 2 s for the leader, and, unless `ECHILD` already showed the leader was reaped elsewhere, try a nonblocking reap. `Outcome::swept` reports verified cleanup (STD-03 §R12–§R14) | scribe |
| Sweep and reap | For every spawned child, attempt a final `SIGKILL` sweep while the leader is unreaped, including on clean exit; wait at most 2 s, then, unless `ECHILD` already showed the leader was reaped elsewhere, try a nonblocking reap (STD-03 §R13, §R14). A pending leader transfers to the background collector. For a spawned child, `Outcome::swept` is true only when group cleanup is verified and the leader was reaped. On Linux, cleanup is verified when the final `SIGKILL` reached the group, or the signal found no group and the leader had already exited. On macOS the signal result does not decide: the kernel's member list must show only the exited, unreaped leader within the 2 s wait. On both platforms a leader that moved to another group makes it `false` (Section 4). It is also true when a held signal prevented spawn; later collection cannot change it. No group signal is sent after the reap | both |
| A pipe still held after the sweep attempt | The readers get up to 2 s; then the run returns what was read with `complete: false`. The held pipe does not change `End`, so `End::Exited` still carries the real status | new |
| Interrupted read | Retried | orbit-office |
| Spawn failure | Typed, with the program and the `io::Error`, so "not installed" (`ErrorKind::NotFound`) is distinguishable | orbit-office |
| System calls | Through `rustix` for supervision and `libc` for signal actions and macOS group membership | scribe |
| Other platforms | Refused | orbit-office |
| Panic or early return | A drop guard attempts the group sweep and bounded reap; a still-pending leader transfers to the background collector | both |
| Cleanup that fails or cannot be verified | Cleanup stays bounded. `Outcome::swept` is false when an outcome is returned; if a required exit status is missing, the run returns `Error::Spawn` | new |

On the normal return path for a spawned child, the readers drain for up to 2 s after
the sweep attempt and bounded reap, before the run releases its signal hold. A
pre-spawn interruption or error can release an acquired hold without a child to sweep
or reap. A collector-owned leader can outlive that run boundary while the collector
retries the wait without signalling.

orbit-office's Linux `/proc` scan after a kill is left out. What it guarded is "nothing still holds the pipes when the call returns", and the readers reaching end of file show that on both platforms; `complete: false` reports when they did not.

## 4. The limits

Before spawn each run reserves one of 64 slots. The guard signals the group and then the leader while the PID is held. After up to two seconds it calls `try_wait` even if the exit probe missed, unless `ECHILD` already showed the leader was reaped elsewhere. A status ends ownership. Observing `ECHILD` disarms signalling and ends ownership without a status. A pending wait or any other wait error transfers the handle into the reserved slot, including on early return and unwind.

One process-lifetime thread starts with all blockable signals masked so it stays out of signal delivery, and scans every pending slot once per pass with nonblocking waits and parks for up to 20 ms between active passes. A transfer wakes it. A stalled child or recurring wait error retains one slot without delaying other children. The worker never signals. Collection frees capacity and cannot revise a returned outcome. The pool refuses excess runs before spawn with `Error::Spawn` and `WouldBlock`. Worker startup failure is cached and prevents spawning. The [timing decision](4_decisions.md#late-leader-collection) scopes the exception to STD-03@3 §R13 while preserving §R22.

- A descendant that calls `setsid`, `setpgid` or daemonizes is not swept and does not make `Outcome::swept` false; a leader that moved itself to another process group is reported with `swept: false`. Such a descendant can keep a reader or stdin-writer thread, with its pipe, after the run returns. Once the run takes the capture, a reader keeps none of what it reads: under `Cap::truncate` it drains and discards until EOF (the pipe closes), and under `Cap::kill` it stops and closes the pipe at the next bytes it reads. Orbit's supervisor is the reference if a consumer needs this.
- A stopped member of the group is continued during the polite stop so it can act on the pending `SIGTERM`; a running member can observe `SIGCONT` if it handles that signal. This narrows the scope's non-goal for stopped descendants; it does not remove the `setsid` limit.
- `SIGKILL`, a crash or the default action of `SIGQUIT` can end the supervising process before it cleans up.
- The caller reaps its children only through this crate: no other waiter, and `SIGCHLD` neither ignored nor set with `SA_NOCLDWAIT`.
- A deadline or grace longer than about ten years is treated as ten years.
- On macOS a group signal does not reach a child whose fork has not finished, so `Outcome::swept` does not depend on what `SIGKILL` returned (such as `EPERM`). While the leader stays unreaped, the supervisor waits for it to exit and polls `proc_listpgrppids` (`only_exited_leader`), re-signalling `SIGKILL` to the group within the same 2 s reap wait until the snapshot contains only that exited leader. A separate state check of an additional PID could miss a descendant forked after the snapshot, so additional members (including one this process may not signal or a killed member whose parent outside the group has not reaped it), inconclusive snapshots, a timeout or a leader reaped elsewhere leave `swept` false. On both Linux and macOS, a leader that moved to another process group (`leader_left_the_group`) is always reported with `swept: false`, and `Outcome::swept` requires the leader reap to succeed. On Linux a `SIGKILL` that the group took is enough, and a successful signal can leave members alive that this process may not signal.
- Linux and macOS only; there is no weaker fallback.

## 5. The environment helper

Both tools cleared the child's environment and passed a named list ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10), and between them they had written seven lists by hand. The crate ships the mechanism and no list of its own:

```rust
cw_supervise::env::allow(&mut command, &["PATH", "HOME", "LANG", "GH_TOKEN"]);
```

It clears the environment, copies each named variable that is set, and skips the rest. `env::Allow` adds a prefix to pass and a prefix never to pass (a tool's own override variables, how scribe keeps its own variables from a child, STD-05 §R11), and `apply_from` takes a snapshot instead of this process's environment. Which names a child gets stays each tool's decision; the seven lists shared only `PATH` and `HOME`.

## 6. What superseded the scope

The umbrella scope was written before the crate. These points of it no longer hold, and the code and this folder win:

| Scope said | Now |
| --- | --- |
| `rustix` for the system calls, "no `unsafe`, no hand-written ABI" | The crate calls `libc` for `sigaction` and macOS group membership. The signal-action choice is recorded in [supervise-parent-signal](../supervise-parent-signal/4_decisions.md) |
| `End` is `Exited`, `TimedOut`, `OutputLimit` | Also `Interrupted(StopSignal)`; `Outcome` also has `swept` |
| Stopped descendants are a non-goal, and `SIGTERM` then `SIGKILL` | The polite stop sends `SIGTERM` then `SIGCONT` |
| "satellites still pins STD-02@3, so the standards sync comes first" | Done; the repository adopts the current canon ([`canon.toml`](../../../canon.toml)) |
| `cw-sandbox` (ORB-18147) was in `someday`; a task comment said its supervision should build on this crate | ORB-18147 was closed as superseded when the port's first task (ORB-38923) was filed. The approved [process-sandbox](../process-sandbox/1_overview.md) port is in its building stage; supervision stays a separate crate, and the caller hands its confined command to this crate or to its own runner |
| scribe adopts after its SQLite phases; orbit-office whenever taken up | Each tool's own task and record; not tracked here |
| Phasing: one task per phase, tagged `cw-supervise` | Phase 1 (the crate, its README, example and tests) is built (ORB-26738) |
