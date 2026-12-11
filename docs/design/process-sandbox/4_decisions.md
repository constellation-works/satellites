---
title: cw-sandbox — Decisions
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-04
status: Draft
feature: process-sandbox
doc_role: decisions
summary: The open choices for a cw-sandbox crate - when to build it, whether it ships credential paths, Bubblewrap's stop, the Landlock floor, the syscall layer and the crate's shape.
---

# cw-sandbox — Decisions

Every entry is open. Each names a recommendation for the operator to accept or change; none is recorded as chosen.

## 1. Build the crate now, or wait for a second adopter

**Status:** open · recommended: build v1 now, scoped to the plugin backend and build shapes

### Context

cw-git was built because two tools needed the same rules ([cw-git decisions](../cw-git/4_decisions.md#the-kit-gets-a-git-crate-sized-by-what-two-tools-need)). Here only Orbit sandboxes children today, and Orbit takes no kit crate.

### Options

- **Build v1 now** for the boundary Orbit's plugin backend and build profile use: explicit roots, read denies, network. The README and `about.md` already name it as the crate the repository starts with, and the hard parts (the Landlock syscalls, the probes, trusted wrappers) are the same for any adopter.
- **Wait** until a second tool needs to confine a child, and size the crate by both, as cw-git was.
- **Port Orbit's whole layer**, agent profile included. Most of it is Orbit policy ([design, section 7](2_design.md#7-what-stays-with-each-tool)), so this would move policy into the kit.

### Consequence of the recommendation

One more public crate to keep stable before an adopter has proven its API. The cost is bounded by keeping the surface to `Boundary`, `Host` and `Confined`.

## 2. Ship a list of credential paths, or not

**Status:** open · recommended: ship none in v1

### Context

Orbit keeps one list (`credential_paths.rs`: `~/.ssh`, `~/.aws`, `~/.config/gh`, Cargo publish tokens, keychains, browser profiles) that every backend denies. Under broad reads that list is the only read boundary. `cw-supervise` ships no list of environment names for the same kind of reason: a list is a judgment about one tool's threats.

### Options

- **None.** The caller names every deny. Under broad reads a caller that forgets one leaves it readable.
- **An opt-in constant**, `cw_sandbox::WELL_KNOWN_CREDENTIALS`, relative to a home directory the caller hands in. Each change to it is a contract change under semver.
- **Denied by default under broad reads.** Safer, and a hidden policy in a mechanism crate.

## 3. Bubblewrap and the polite stop

**Status:** open · recommended: keep `--die-with-parent` and the pid namespace, drop `--new-session`, document that the program gets no grace

### Context

Under Bubblewrap, `cw-supervise`'s `SIGTERM` reaches `bwrap`, not the program ([design, section 5](2_design.md#5-with-cw-supervise)). Orbit passes `--new-session` so a child cannot push input into the caller's terminal with `TIOCSTI`. `cw-supervise` gives the child pipes, not the terminal, and Linux 6.2 and later can turn `TIOCSTI` off.

### Options

- **As recommended.** The program stays in the supervised group; the pid namespace still kills what escapes it.
- **Keep `--new-session`**, as Orbit does. Defends a caller that hands the child its terminal.
- **Forward the stop**: run a small init inside the namespace that passes `SIGTERM` to the program and waits out the grace. Gives the program its grace, and adds a process the crate must ship or find.

## 4. What Landlock ABI v1 requires

**Status:** open · recommended: ABI 2 floor, each requested right refused below its own ABI; restricted network modes require ABI 10

### Context

ABI 2 is Linux 5.19; ABI 6 adds scopes for signals and abstract Unix sockets, which close two ways out of a read and write boundary. Orbit requires 2, 3 for writes and 4 for TCP, but its TCP-only rules do not enforce this proposal’s UDP restrictions. ABI 10 adds UDP bind and connect/send rights. The [network contract](2_design.md#network-contract) defines the covered operations, preconditions and exclusions.

### Options

- **As recommended.** Require ABI 2 generally, ABI 3 for truncate, and ABI 10 plus actual TCP and UDP rights for `None` (the default) and `Tcp`; `Any` requires no network ABI. Apply ABI 5 and 6 protections when available. On older kernels signal and abstract socket restrictions can be absent; the proposed network report does not report those scopes. The default is refused on ABI 2–9 rather than silently leaving UDP open.
- **Require 6 globally.** Holds the signal and abstract socket scopes on every Landlock host, but restricted network modes still require ABI 10. This refuses more hosts even for `Any`.
- **Change the network contract.** A separately named TCP-only mode could work at ABI 4 while explicitly leaving UDP to the host; that is a different public contract, not a fallback for `None` or `Tcp`, and needs its own operator decision.

## 5. Raw syscalls or the `landlock` crate

**Status:** open · recommended: the `landlock` crate

### Context

Orbit issues the syscalls itself with its own structure layouts. The [`landlock`](https://docs.rs/crate/landlock/latest) crate (0.4.8, 2026-11-20) is maintained by the Landlock maintainers, tracks new ABIs and depends on `libc`, `thiserror` and `enumflags2`.

### Options

- **The crate.** One new dependency (`enumflags2`), reviewed under `deny.toml`; new ABIs arrive with it. Its own compatibility mode must be set to hard requirement so it never downgrades silently.
- **Own the syscalls.** No new dependency; the crate keeps the ABI structures and their tests itself.

## 6. One crate, or one per backend

**Status:** open · recommended: one crate, `cw-sandbox`, backends selected at run time

### Options

- **One crate.** One `Boundary`, one probe, one error; platform code behind `cfg`.
- **Per backend** (`cw-landlock`, `cw-bwrap`, `cw-seatbelt`). Each smaller and adoptable alone, and the caller writes the choice and the shared boundary itself.
