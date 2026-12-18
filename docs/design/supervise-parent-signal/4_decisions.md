---
title: Supervise parent signal — Decisions
owner: claude
created_date: 2026-11-30
updated_date: 2026-12-17
status: Accepted
feature: supervise-parent-signal
doc_role: decisions
summary: The choices behind cw-supervise holding stop signals - that the crate does it itself and by default, that it brings the kit's first unsafe code, how a run then ends, and SIGCONT at the polite stop.
---

# Supervise parent signal — Decisions

The operator approved the [design](2_design.md) on 2026-11-30: the first of the four options in the first entry, the `unsafe` code of the second by name, and the other two with them. ORB-30811 implements these choices.

## The crate holds the stop signals itself, with no switch

**Recorded:** 2026-11 · chosen by the operator on 2026-11-30 from four options · [STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md)@2 §R12

### Context

A program on the kit that is told to stop ends at once and leaves its child running ([overview](1_overview.md#1-motivation)). STD-03 §R12 puts the stop on a parent signal with the supervisor.

### Decision

`cw-supervise` holds `SIGINT`, `SIGTERM` and `SIGHUP` while a run is live, for every program, when they are at their default action. The alternatives:

- **A cancel handle only.** The crate gains a way to stop a run from the program's code, and each program installs its own signal handler and wires it. Every program then repeats the same handler, with the same `unsafe` or the same dependency, and one that forgets leaves children behind.
- **On request.** The same code, behind a call a program must make. A program that does not know to ask keeps today's fault.
- **Nothing.** A tool that needs this keeps a supervisor of its own beside the kit's.

### Consequences

- A program gets the rule by moving its pin, with nothing to wire.
- Cost: a library changes signal actions for the length of a run. The rule that only a default action is taken over, and given back after, keeps that out of the way of a program with its own handling.
- A program that handles the signals itself gets no help from the crate. A cancel handle can be added when one needs it.

## The kit's first unsafe code, in one module

**Recorded:** 2026-11 · approved by name by the operator on 2026-11-30

### Context

Taking over a signal and giving it back means `sigaction`, which Rust reaches only through `unsafe`. Before this change the kit had no `unsafe` code.

### Decision

A `signal/` module in `cw-supervise` holds the signal-handling `unsafe` blocks, each a single system call with its safety comment, through `libc`. The macOS process-group probe also uses `unsafe` in `run/group/darwin.rs`. The alternative is the `signal-hook` crate, whose call to set a flag is safe. By its own documentation its handler stays installed once registered and the default action is not restored, and it cannot tell whether a signal was ignored before. So it cannot keep two rules of the design: give the action back, and leave an ignored signal ignored.

### Consequences

- The rules of the design hold exactly, and `nohup` keeps working.
- Cost: `unsafe` in a crate that advertised none. Signal-handling `unsafe` is confined to `signal/`, and the handler does one atomic store.
- The crate's README and docs change to say where the `unsafe` is.

## An interrupted run is its own outcome, and the signal is delivered again

**Recorded:** 2026-11 · approved

### Context

After the group is stopped, the program still has to end, and the shell should see what it would have seen without the kit.

### Decision

`End` gains `Interrupted(StopSignal)`. When the last live run ends, the old action is put back and the signal is sent again, so the program ends by that signal. The alternatives were to exit with a code the crate chooses, which hides the signal from the shell, and to return the outcome and leave ending to the program, which lets a program carry on after being told to stop.

### Consequences

- A program that matches `End` without a wildcard must add the case when it moves its pin.
- In the usual program the case is never reached: it ends inside `run`.

## The polite stop sends SIGCONT

**Recorded:** 2026-11 · approved

### Context

A stopped child cannot act on `SIGTERM`, so it loses the grace and is killed without cleanup. A child can be stopped by reading the terminal from its own group.

### Decision

Every polite stop sends `SIGTERM`, then `SIGCONT`, to the group. There is no option. The alternative, leaving it as a documented limit, keeps a lock file behind in the case the grace exists to prevent.

### Consequences

- A stopped child gets the same chance to clean up as a running one.
- Cost: a child that was stopped on purpose is continued at the stop. It is about to be killed in any case.

## Signal restoration at the last-run boundary

**Recorded:** 2026-11 · implementation detail in ORB-30811

### Context

The library controls the three dispositions, and the program controls
which threads can receive signals. POSIX `sigaction` changes the action
for future deliveries. A handler already dispatched on another thread
can still be between entering the handler and recording its signal.
Also, the Linux x86-64 glibc wrapper can add its internal `SA_RESTORER`
flag while restoring a default action.

### Decision

Restore the saved actions through `sigaction` and send any recorded
signal while the last-run guard still excludes new runs. A handler that
stores after that point can leave a record for the next run, which will
skip spawning and deliver it on release. The last-run boundary cannot
wait for arbitrary host threads without changing the one-store handler
or taking control of the host's signal masks. On the normal spawned path each
run attempts its final sweep and bounded reap, then drains output before
releasing its hold. A signal can prevent spawn, leaving no child to clean up.
If I/O setup fails after spawn, the group guard attempts sweep and reap before
the hold is released, without the normal reader-drain path. Cleanup may still
be unverified: a pending leader can have been transferred
to the process-lifetime collector, which does not delay restoration or
signal re-delivery. If re-delivery ends the process before that leader is
collected, collection stops with the process.

Restore the effective disposition, mask and flags through libc. On Linux
x86-64 a fresh default action can acquire the wrapper's private
`SA_RESTORER` flag on restoration. The default signal behavior stays the
same.
