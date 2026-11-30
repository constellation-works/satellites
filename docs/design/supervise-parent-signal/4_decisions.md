---
title: Supervise parent signal — Decisions
owner: claude
created_date: 2026-11-30
updated_date: 2026-11-30
status: Accepted
feature: supervise-parent-signal
doc_role: decisions
summary: The choices behind cw-supervise holding stop signals - that the crate does it itself and by default, that it brings the kit's first unsafe code, how a run then ends, and SIGCONT at the polite stop.
---

# Supervise parent signal — Decisions

The operator approved the [design](2_design.md) on 2026-11-30: the first of the four options in the first entry, the `unsafe` code of the second by name, and the other two with them. None is built.

## The crate holds the stop signals itself, with no switch

**Recorded:** 2026-11 · chosen by the operator on 2026-11-30 from four options; not built · [STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md)@2 §R12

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

**Recorded:** 2026-11 · approved by name by the operator on 2026-11-30; not built

### Context

Taking over a signal and giving it back means `sigaction`, which Rust reaches only through `unsafe`. No kit crate has `unsafe` code today.

### Decision

A `signal/` module in `cw-supervise` holds every `unsafe` block, each a single system call with its safety comment, through `libc`. The alternative is the `signal-hook` crate, whose call to set a flag is safe. By its own documentation its handler stays installed once registered and the default action is not restored, and it cannot tell whether a signal was ignored before. So it cannot keep two rules of the design: give the action back, and leave an ignored signal ignored.

### Consequences

- The rules of the design hold exactly, and `nohup` keeps working.
- Cost: `unsafe` in a crate that advertised none. It is confined to one module, and the handler does one atomic store.
- The crate's README and docs change to say where the `unsafe` is.

## An interrupted run is its own outcome, and the signal is delivered again

**Recorded:** 2026-11 · approved, not built

### Context

After the group is stopped, the program still has to end, and the shell should see what it would have seen without the kit.

### Decision

`End` gains `Interrupted(StopSignal)`. When the last live run ends, the old action is put back and the signal is sent again, so the program ends by that signal. The alternatives were to exit with a code the crate chooses, which hides the signal from the shell, and to return the outcome and leave ending to the program, which lets a program carry on after being told to stop.

### Consequences

- A program that matches `End` without a wildcard must add the case when it moves its pin.
- In the usual program the case is never reached: it ends inside `run`.

## The polite stop sends SIGCONT

**Recorded:** 2026-11 · approved, not built

### Context

A stopped child cannot act on `SIGTERM`, so it loses the grace and is killed without cleanup. A child can be stopped by reading the terminal from its own group.

### Decision

Every polite stop sends `SIGTERM`, then `SIGCONT`, to the group. There is no option. The alternative, leaving it as a documented limit, keeps a lock file behind in the case the grace exists to prevent.

### Consequences

- A stopped child gets the same chance to clean up as a running one.
- Cost: a child that was stopped on purpose is continued at the stop. It is about to be killed in any case.
