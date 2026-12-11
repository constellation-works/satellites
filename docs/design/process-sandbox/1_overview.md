---
title: cw-sandbox — Overview
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-04
status: Draft
feature: process-sandbox
doc_role: overview
stage: proposed
next: The operator decides the open entries in the decisions.
summary: A kit crate that confines a child process to named read roots, write roots and a network rule with Landlock, Bubblewrap or Seatbelt, fails closed when the host cannot hold the boundary, and hands the confined command to cw-supervise.
---

# cw-sandbox — Overview

A proposal for the crate the README lists as "a cross-platform process sandbox (Landlock, Bubblewrap, Seatbelt)", not yet approved. `cw-supervise` bounds a child in time and output. `cw-sandbox` would bound what the child can reach on the machine: which files it reads, which it writes, and which IP TCP and UDP operations it may initiate. The [design](2_design.md) holds the scope and the API, and the [decisions](4_decisions.md) the choices still open.

## 1. Motivation

Read on 2026-12-04 from orbit's `agent-main` (`409269a`). Orbit confines children with three OS mechanisms, all in `crates/orbit-exec` (about 12,000 lines with tests):

| Mechanism | Orbit's module | What orbit confines with it | What it holds |
| --- | --- | --- | --- |
| Landlock (Linux kernel LSM) | `linux_landlock/` | plugin backends, from paths the operator granted | reads, writes, TCP bind and connect; refuses below the ABI a right needs |
| Bubblewrap (`bwrap`, user namespaces) | `linux_sandbox/` | CLI agents (Claude, Codex, Gemini, Grok) | writes, through a read-only `/` with writable binds; a mask over credential paths; private `/dev`, `/proc`, `/tmp`; a pid namespace |
| Seatbelt (`sandbox-exec`, SBPL) | `macos_sandbox/` | CLI agents and plugin backends on macOS | writes, read denies, network; deny by default with broad reads allowed |
| Bubblewrap and Seatbelt, deny-read profile | `build_sandbox/` | install-time plugin builds and scripts | reads and writes to a constructed root; no network, or TCP to port 443 only through Landlock |

Most of that code is Orbit policy: resolving `fsProfile` globs, provider state directories, the `.orbit` store exceptions, Cargo cache grants, plugin-broker masks. Under it sits a smaller layer that any tool running an untrusted child needs and that is hard to get right:

- **Landlock has no libc wrapper.** Orbit issues the three syscalls by hand, with its own copies of the ABI structures, and builds the ruleset in the parent so the child only calls `prctl(PR_SET_NO_NEW_PRIVS)` and `landlock_restrict_self` between `fork` and `exec`.
- **Landlock has no deny rule.** A read deny under a read root is made by granting the root's other children and not the denied path's ancestors (`linux_landlock/boundary.rs`, `workspace.rs`).
- **Each right needs a minimum ABI**, and orbit refuses a boundary the kernel cannot hold rather than running the child with the right open: ABI 2 for `REFER`, 3 for `TRUNCATE`, 4 for TCP.
- **The wrappers are found only at trusted absolute paths** (`/usr/bin/bwrap`, a root-owned bundled copy, `/usr/bin/sandbox-exec`), never through `PATH`, because a wrapper found on `PATH` can be a fake that confines nothing.
- **Availability is probed by applying a sandbox**, not by finding the binary: Bubblewrap can be present while user namespaces are disabled, and Seatbelt refuses a second profile inside a sandboxed process (exit 71, `sandbox_apply`).
- **A missing sandbox is a refusal**, never an unconfined run, unless the caller opts out by name ([orbit decision: availability is a host precondition](https://github.com/constellation-works/orbit/blob/agent-main/docs/design/policy-sandbox/4_decisions.md#sandbox-availability-is-a-host-precondition-not-a-runtime-fallback)).
- **SBPL is text.** A path must be resolved to its physical location and escaped before it is written into a `subpath`, `literal` or `regex` filter.

These are mechanism ([STD-02](../../standards/STD-02-architecture-and-errors/STD-02.md) §R4). They are the layer this crate would own.

## 2. Core Concepts

- **Boundary.** What the child may reach, as concrete absolute paths and one network rule: read roots, write roots, read denies beneath them, and network `None`, `Any` or a list of TCP ports. `None` denies TCP bind/connect and UDP bind/connect/send; `Tcp` permits TCP bind/connect only on listed ports and denies those UDP operations; `Any` adds no network restriction. These rules cover IPv4 and IPv6, including loopback, under the preconditions and exclusions in the [design](2_design.md#network-contract). No globs and no policy language; the caller resolves its own rules to paths first.
- **Backend.** One OS mechanism that enforces a boundary: Landlock, Bubblewrap or Seatbelt.
- **Probe.** A check that applies a trivial sandbox on this host and reports which backends work and, for Landlock, which ABI.
- **Confined command.** A `std::process::Command` changed so that the child starts inside the boundary: wrapped in `bwrap` or `sandbox-exec`, or given a Landlock hook that runs before `exec`. The caller passes it to `cw_supervise::Run`.
- **Enforcement report.** For each part of the boundary, whether the backend holds it in the kernel or leaves it to the host; network reports the effective mode and TCP and UDP separately. A boundary that asks for something the chosen backend cannot hold fails before spawn.

## 3. At a Glance

| Concern | Where |
| --- | --- |
| The crate | a new `crates/cw-sandbox/`, depending on no kit crate |
| How it meets `cw-supervise` | [design, section 5](2_design.md#5-with-cw-supervise) |
| What stays with Orbit | [design, section 7](2_design.md#7-what-stays-with-each-tool) |
| What v1 leaves out | [design, section 8](2_design.md#8-out-of-scope) |
| Choices for the operator | [decisions](4_decisions.md) |

## 4. Who takes it

No tool is committed. Orbit takes no `cw-*` crate today and has its own supervisor, so it would adopt only under a design of its own in orbit, starting with the plugin backend boundary, whose shape this crate's `Boundary` follows. A second tool that runs untrusted children (a build step, a hook, an agent's command) is the reason to build it; [decision 1](4_decisions.md#1-build-the-crate-now-or-wait-for-a-second-adopter) asks whether to wait for one.
