---
title: cw-sandbox — Overview
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-23
status: Accepted
feature: process-sandbox
doc_role: overview
stage: building
next: Compare Orbit's sandbox code with the crate, then draft the first Orbit switch (ORB-38925).
summary: A kit crate that takes over Orbit's generic process-sandbox code - Landlock, Bubblewrap, Seatbelt and the per-run broker socket - in four stages, each proved against Orbit's own sandbox gates before it is released.
---

# cw-sandbox — Overview

On 2026-12-19 the operator ordered Orbit's generic sandbox modules, the broker included, ported into `cw-sandbox`. This folder is the design for that port. The operator approved it on 2026-12-19, with every recommendation in the [decisions](4_decisions.md) accepted. It replaces the 2026-12-04 proposal that stood here, a new crate around a `Boundary` of path roots: that proposal was never approved, and the [decisions](4_decisions.md#the-crate-is-a-port-of-orbits-code-not-a-new-design) record what happens to each of its open questions.

The [design](2_design.md) holds the line between what moves and what stays, the crate's surface and the staged plan. Three specs hold the detail: the [module map](specs/module-map.md) gives every Orbit file a verdict and a reason, the [broker contract](specs/broker.md) states what the broker promises, and the [Seatbelt contract](specs/seatbelt.md) what the profile writer does.

## 1. Motivation

Orbit confines children with three OS mechanisms and lets a confined child reach the host through one socket. Read at orbit `77e31a430b` (lines exclude tests):

| Part | Where in Orbit | Lines | What it does |
| --- | --- | --- | --- |
| Landlock | `crates/orbit-exec/src/linux_landlock/` | 1,844 | restricts a child from a list of path grants; refuses a right the kernel's ABI cannot hold |
| Bubblewrap | `crates/orbit-exec/src/linux_sandbox/` | 3,127 | compiles an ordered rule list into `bwrap` mounts over a read-only host root |
| Seatbelt | `crates/orbit-exec/src/macos_sandbox/` | 1,737 | compiles the same rule list into an SBPL profile for `sandbox-exec` |
| Build profiles | `crates/orbit-exec/src/build_sandbox/` | 2,542 | deny-by-default profiles for plugin builds and scripts, on the two backends above |
| Broker | `crates/orbit-runtime/src/host/plugin/broker/` | 2,172 | a per-run Unix socket whose server authenticates each peer against the sandbox it started |

Under Orbit's policy sits code any tool that runs an untrusted child needs and that is costly to get right: three Landlock syscalls with no libc wrapper, a deny made from allows because Landlock has none, wrappers trusted only at absolute paths, wrapper probes that apply a sandbox instead of looking for a binary, SBPL text that must be escaped, and a socket that proves who is calling by asking the kernel. Today that code can only be used from inside Orbit.

The earlier task for this, ORB-18147, set the method the design keeps: port the code, do not redesign it, and let Orbit's own goldens prove nothing changed.

## 2. Core Concepts

- **Clause.** One unit of a sandbox artifact: a Landlock path grant, a group of `bwrap` arguments, a group of SBPL lines. The crate owns every clause; the caller chooses which clauses and in what order.
- **Writer.** The crate type that collects clauses into one artifact and turns a `std::process::Command` into a confined one: a Landlock ruleset, a Bubblewrap plan, a Seatbelt profile.
- **Rule list.** An ordered list of absolute path globs, each optionally negated with `!`, where the last match wins. It is the grammar Orbit's resolved `fsProfile` already uses, so Orbit's lists pass through unchanged.
- **Probe.** A check of whether a backend can confine on this host. For the two wrappers it applies a trivial sandbox, so one that is installed but cannot confine counts as unavailable. For Landlock it is the kernel's ABI number, and a right that number cannot hold is refused.
- **Broker.** A server on a per-run Unix socket that hands a request to the caller's handler only after the kernel confirms the peer runs inside the sandbox the server was anchored to.
- **Anchor.** What the broker compares a peer against: on Linux the sandbox's pid namespace, on macOS the `sandbox-exec` process the caller spawned.
- **Candidate.** The `agent-main` commit a stage proposes to release. Orbit's switch is proved against it before the operator publishes it.

## 3. At a Glance

| Concern | Where |
| --- | --- |
| The line between crate and Orbit | [design, section 2](2_design.md#2-the-line) |
| Every Orbit file, with its verdict | [module map](specs/module-map.md) |
| The crate's surface and dependencies | [design, section 3](2_design.md#3-the-crate) |
| The broker boundary | [design, section 4](2_design.md#4-the-broker) and the [broker contract](specs/broker.md) |
| The Seatbelt profile writer | the [Seatbelt contract](specs/seatbelt.md) |
| Platforms | [design, section 5](2_design.md#5-platforms) |
| The stages, their tasks and gates | [design, section 6](2_design.md#6-the-staged-port) |
| How Orbit pins the crate | [design, section 7](2_design.md#7-how-orbit-pins-the-crate) |
| The security review of each stage | [design, section 8](2_design.md#8-security-review-per-stage) |
| The choices and what each costs | [decisions](4_decisions.md) |

## 4. Who takes it

Orbit, stage by stage, before Orbit 1.0.0 ([design, section 6.3](2_design.md#63-the-stages)). The crate holds all four stages and is released as `0.1.0`; none of the four switches has landed. Orbit takes no `cw-*` crate today, so the first switch is also its first kit dependency. No other tool is committed. The crate is written to be used without Orbit: it names no Orbit path, provider, task or policy type, and its README and example confine a child from a plain rule list.

## Task References

- ORB-38893: the epic for the port.
- ORB-38894: wrote this design.
- ORB-38923: created the crate with stage 1's modules.
- ORB-38926: added `process` and `broker`, stage 2.
- ORB-38928: added `seatbelt`, stage 3.
- ORB-18147: the earlier port task, closed as superseded when the first staged task is filed ([design, section 6.4](2_design.md#64-tasks-to-file-in-order)).
