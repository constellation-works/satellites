---
title: cw-sandbox — Design
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-23
status: Accepted
feature: process-sandbox
doc_role: design
summary: Which of Orbit's sandbox and broker code moves into cw-sandbox and which stays, the crate's surface and dependencies, the four stages with their tasks and gates, how Orbit pins the crate, and the security review each stage owes.
---

# cw-sandbox — Design

Approved by the operator on 2026-12-19. The reasons are in the [overview](1_overview.md) and the choices in the [decisions](4_decisions.md). Facts about Orbit were read from its `agent-main` at `77e31a430b` on 2026-12-19; the [module map](specs/module-map.md) cites the file and line behind each one.

## 1. The method

The crate is a port. An algorithm moves as it is: the same syscalls, the same argument order, the same SBPL lines. What changes at the crate's edge is the vocabulary: Orbit's error, environment and request types are replaced by the crate's own. Nothing about what a child may reach changes in Orbit as a result of the port.

Orbit already has the proof that nothing changed. Its sandbox profile goldens record the exact `bwrap` argument list and SBPL profile for each policy fixture, and its Linux and macOS sandbox suites run real children under each backend. Every stage ends with those goldens byte-identical and those suites green on the switched code. A stage that needs a golden to change has left the method and stops.

A behaviour change the port turns up, such as a stricter check on a wrapper, is not made inside a stage. It is filed as its own task and lands in the crate after the switch, where it shows up in Orbit as a deliberate golden or test change.

## 2. The line

A piece of code moves when its behaviour can be stated without naming anything of Orbit's: no Orbit path or variable, no provider, no task, plugin, activity or workflow, no Orbit policy type. It stays when it encodes a judgment about what an Orbit child should reach, or a protocol between Orbit's own parts.

Applied to the source, the line does not fall between directories. It falls inside the two profile compilers.

| Layer | What it is | Where it goes |
| --- | --- | --- |
| Clauses | A Landlock grant and the carve-out that makes a deny. A group of `bwrap` arguments: the read-only host root, a bind, a mask, the mounts one rule compiles to. A group of SBPL lines: a rule's filter, a mask, a network mode, the pins on a denied path's ancestors. Wrapper trust, probes, descriptor inheritance, write-root creation. The broker's socket, frame and peer check. | the crate |
| Assembly | Which clauses a profile has and in what order: `compile_linux_bwrap_argv`, `compile_macos_sandbox_profile`, the build and script profiles. Each interleaves generic clauses with Orbit's own (Cargo caches, provider state, the `/tmp/orbit-workspace` alias). | stays in Orbit, rewritten as calls on the crate's writers |
| Lists and protocol | The credential locations, provider directories, the host tool-state table, the writable devices, the scratch roots, `fsProfile` resolution, the broker's request schema and tool tables, deferral notices, the bundled `bwrap`. | stays in Orbit |

The crate owns every clause and Orbit owns the choice and order of clauses. That is what keeps the goldens byte-identical without the crate learning Orbit's policy: Orbit's assembler still decides the order, and each clause emits what it emitted before. It is also what makes the crate usable alone, because the hard parts (a deny inside an allow, the rename-aside defence, escaping, the kernel peer check) are all clauses.

The split only works if a clause is no larger than the smallest run of generic output between two of Orbit's own. Orbit's order is the security contract: in SBPL the last match wins, and the macOS compiler places its credential denies and its provider re-allow between the rule clauses on purpose (`macos_sandbox/compile.rs:340–346`). A clause that covered two such runs would force Orbit's lines to move. [Section 3.2](#32-writers) sizes the clauses by that rule.

One type crosses the line. Orbit's resolved profile is two ordered lists of absolute globs (`ResolvedFsProfile { read, modify }`, `orbit-types/src/policy/policy_def.rs:196`). The crate's rule list is the same grammar, so each of Orbit's lists converts to it without loss, and the rule clauses of both backends take it as their input. ORB-18147 asked for exactly this seam.

Counted from the per-file verdicts, roughly half of the 11,400 non-test lines in the five parts move. That is an estimate; the [module map](specs/module-map.md) names every file.

## 3. The crate

### 3.1 Modules

| Module | Target | Holds | Stage |
| --- | --- | --- | --- |
| `rule` | any | the rule list: parse, last-match-wins evaluation, the glob translation, expansion against the filesystem | 1 |
| `path` | Unix | physical-path resolution with a missing tail; creating a write root one component at a time | 1 |
| `fd` | Unix | passing chosen descriptors to a child at fixed numbers | 1 |
| `landlock` | Linux | the ABI query, grants, the carve-out algebra, the boundary, the ruleset writer, the TCP-only ruleset | 1 |
| `process` (crate-only) | Linux, macOS | a process's start key and parent; on Linux the pid-namespace leader and its identity | 2 |
| `broker` | Linux, macOS | the run socket, the anchor, the server, the client exchange ([contract](specs/broker.md)) | 2 |
| `seatbelt` | Unix to render, macOS to run | the wrapper path, the apply probe, SBPL escaping and filters, the profile writer | 3 |
| `bwrap` | Linux to run, any to render | wrapper trust, the apply probe, the mountinfo reader, the plan writer | 4 |

`rule` takes its expansion from `linux_sandbox/` in stage 1, three stages before the rest of that directory moves, because Landlock's read exclusions call it (`linux_landlock/boundary.rs:241`). A renderer builds on every target because Orbit renders Linux plans on other targets for its tests today (`linux_sandbox/root.rs:28`), and the crate's own golden tests then run on both CI hosts.

### 3.2 Writers

Each backend has one writer. A caller starts it, adds clauses in the order it wants them emitted, and ends with `confine`. Landlock modifies the caller's `Command` in place (preserving its existing `env_clear()` and explicit mappings). Bubblewrap and Seatbelt cannot inspect whether `env_clear()` was called on an incoming `std::process::Command`, so reconstructing a wrapper from `Command`'s getters alone cannot distinguish a cleared command from an inherited one with the same explicit mappings; both wrappers therefore build a fresh wrapper `Command` from `(program, args)` with an empty environment (`env_clear()`), and the caller applies its complete allowlisted environment (matching `linux_sandbox/spawn.rs:54–81` and `macos_sandbox/spawn.rs:26–59` at Orbit `77e31a430b`), working directory, standard streams and inherited descriptors to the returned command, with no environment values in wrapper `argv` ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10, §R12). What a child needs open until it starts belongs to the command: no backend hands the caller a guard to keep. The names below are the proposal; each stage's port fixes the ones it ships. The shapes are fixed now, because each one is a behaviour of Orbit's that the port must keep.

**Landlock.**

```rust
// 1. Check the rights against the kernel before anything is created.
let scope = landlock::Scope { confine_writes: true, deny_tcp }.require(landlock::abi())?;
// 2. Compile the grants. Host grants are carved by the read denies; the rest are added as given.
let grants = landlock::Boundary { read, read_denies, read_exclusions, write, write_files }
    .grants(landlock::Extra { carved: &host_grants, uncarved: &program_and_device_grants })?;
// 3. Build the ruleset in the parent and attach it, with any descriptors the child inherits.
//    The command holds the ruleset and the descriptors from here.
landlock::Ruleset::new(&grants, scope)?.inherit(&fds).confine(command)?;
```

- **The check comes first.** Compiling grants can create a missing write root, so the rights are refused before it runs (`linux_landlock/spawn.rs:28–31`).
- **The caller states the scope.** `Scope` has no default, and `Ruleset::new` refuses a write grant under a scope that does not confine writes, because that ruleset would leave every path writable. Compiling does not know the scope, so a missing write root may have been created by then. Orbit's plugin backend always confines writes, which needs ABI 3 even with no write root (`boundary.rs:253–268`). That choice is Orbit's; the check is the crate's.
- **Two kinds of extra grant.** Orbit carves its host grants by the read denies and then adds the program's own grants and four writable devices uncarved (`boundary.rs:113–144`). One list would lose the difference. Which paths go in each stays Orbit's.
- **The ruleset moves out of the way.** A descriptor the child inherits at a fixed number would replace a ruleset sitting on that number, so the ruleset is first moved above every target (`ruleset.rs:271–278`).
- **A second, network-only ruleset.** `landlock::tcp_connect_only(command, port)` handles TCP bind and connect and grants one connect port, with no filesystem right, so it can sit under `bwrap` (`ruleset.rs:305–361`).

**Bubblewrap.**

```rust
let mut plan = bwrap::Plan::host_readonly(wrapper)?;      // or empty_root(..), or render_only()
plan.git_metadata(&worktree)?;
plan.bind_writable(&cache_dirs)?;                         // the caller's own binds, where it wants them
let outcome = plan.rules(&modify, scope, bwrap::Unmountable::Refuse)?;   // or Report
plan.alias(&host_path, &inside_path)?;
plan.mask(&hidden_dirs, &hidden_files)?;
plan.bind_by_descriptor(authority)?;
plan.chdir(&cwd);
let mut command = plan.confine(program, args)?;           // cleared wrapper Command; it holds the mount sources
for (key, value) in allowlisted_env {
    command.env(key, value);
}
```

- **The rule clause has two modes, as Orbit's compiler does.** For a direct invocation it refuses two kinds of deny. The first overlaps a writable root and cannot be pinned by a mount: an exact or subtree deny whose path is absent, or a glob that is neither exact nor a subtree (`linux_sandbox/argv.rs:207–219`, `rules.rs:164–197`). The second matches a dangling link, wherever it is (`argv.rs:222–233`). An absent deny outside every writable root is not refused: it compiles with no mount, because nothing inside the sandbox can create it. For a caller that guards the run afterwards, neither kind is refused and both are reported.
- **The rule clause returns what it could not mount.** `outcome` carries the narrow grants with no path to bind and the denies that `Refuse` would have refused, each with the reason. The expansion is on the `Rules` value the clause reads. Orbit's post-run guard is built from that expansion, so the guard and the mounts still come from one walk (`argv.rs:309–323`, `types.rs:34–49`). The guard itself stays in Orbit.
- **The mask clause refuses; it does not skip in silence.** A path to hide that has a grant inside it, or that is also reachable through an alias, refuses the plan (`credentials.rs:126–142`), and so does one that is neither a directory nor a regular file. A path that does not exist cannot be hidden; the clause returns it. Which paths to hide, and which of them to create first, stays Orbit's.
- **A bind by descriptor keeps its evidence.** `bind_by_descriptor` replaces a writable bind's source with an open descriptor and records the object's device and inode, and refuses when the plan has no such bind (`argv.rs:386–438`).
- **Three starts.** `host_readonly` is the agent posture. `empty_root` is deny by default, from Orbit's build profile (`build_sandbox/linux.rs:56`). `render_only` leaves the host entries out so that a golden is the same on every machine, and cannot be launched (`argv.rs:361–382`).
- **A caller-added Bubblewrap candidate is checked twice**: before the probe executes it and again at launch (`probe.rs:236`, `spawn.rs:63–66`). The distribution's `/usr/bin/bwrap` is accepted by path and is not checked for ownership.
- **`confine` builds a cleared wrapper command.** Like Seatbelt, `std::process::Command` does not expose whether `env_clear()` was called, so reconstructing a `bwrap` command from `Command`'s getters alone cannot preserve a caller-cleared environment. `confine` takes `program` and `args`, builds a new `bwrap` command with `env_clear()` applied, and returns it holding any mount-source descriptors open; if stage 4 instead accepts a caller `Command`, it must take an explicit environment policy rather than inspecting `get_envs()`. The caller applies its complete allowlisted environment (matching `linux_sandbox/spawn.rs:54–81` at Orbit `77e31a430b`), standard streams and inherited descriptors to the returned command, with no environment values in `bwrap`'s `argv` ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10, §R12).

**Seatbelt.**

```rust
let mut profile = seatbelt::Profile::deny_default();      // or Profile::empty() for the caller's own preamble
profile.raw(CALLER_PREAMBLE);
profile.write_rules(&modify, scope)?;                     // allow and deny file-write*, in rule order
profile.pin_denied_ancestors(&read, &modify, &scratch_roots)?;
profile.raw(&caller_credential_clauses);
profile.read_denies(&read)?;
profile.network(seatbelt::Network::Loopback);
let mut command = profile.confine(program, args)?;        // Result<Command>; profile application happens when it runs
for (key, value) in allowlisted_env {
    command.env(key, value);
}
```

- **Three rule clauses, not one.** Orbit emits the write rules, then the pins, then its own credential denies and provider re-allow, then the read denies (`macos_sandbox/compile.rs:326–355`). The read denies come last so that an operator's deny outranks the provider's carve-out. Each run is its own clause so that Orbit's lines keep their place.
- **The pins take three inputs.** They are computed from both rule lists and from the scratch roots every profile may write (`compile.rs:508–537`, `:13`). The scratch roots are Orbit's list and arrive as an argument.
- **A scoped write rule is checked when it is filtered.** Its literal prefix is resolved, and the rule is refused if the physical path leaves the scope (`sbpl_filter.rs:23–34`).
- **`confine` builds a cleared wrapper command; it does not apply the profile.** `Profile::confine(program, args)` returns `Result<Command, Error>` and looks up the fixed `/usr/bin/sandbox-exec`; it has no wrapper-candidate argument and returns `Error::Wrapper` if that path is not executable. The SBPL remains text until macOS applies it when the returned command runs. If the kernel rejects it, `sandbox-exec` exits without running the program, so the failure is observed from the child process rather than returned by `confine`. The command starts with an empty environment (`env_clear()`); the caller adds its complete allowlisted environment (matching `macos_sandbox/spawn.rs:26–59` at Orbit `77e31a430b`), working directory, streams and inherited descriptors, with no environment values in wrapper `argv` ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10, §R12). The [Seatbelt contract](specs/seatbelt.md) holds the surface as built and what stage 3 established.
- **`raw` exists.** Orbit's assembler writes its own SBPL between the crate's clauses. Text passed to `raw` is the caller's responsibility; every path the crate itself writes is resolved and escaped.

**Descriptors across spawn.** Where descriptors must stay open until the child starts — a Landlock ruleset descriptor or the mount-source descriptors a `bwrap` argument names — the hook that uses them owns them. They stay open, close-on-exec, until the `Command` is dropped, so there is no guard to drop too early. Seatbelt needs no descriptor. `landlock::tcp_connect_only` still goes on a command before `fd::attach`: the ruleset takes a free number, which may be one of the targets.

**Descriptors the child inherits.** `fd::Inherited` pairs an owned, shared handle with the number the child sees it at. The hook that maps it holds the handle, so a number the caller closed can never name another file by the time of the spawn. The price is that the object stays open in the parent until the `Command` is dropped, which a parent reading a pipe to its end has to know.

### 3.3 What every clause does

| Rule | How |
| --- | --- |
| Fail closed | Landlock refuses unsupported rights before building a ruleset; invalid rules, paths and masks are refused during construction. Callers treat an unavailable wrapper probe as no-run. Seatbelt applies its profile only when `sandbox-exec` runs; on refusal, that command exits without running the target. There is no weaker mode and no best-effort flag. |
| Physical paths | A path is resolved to its physical location before it is compiled, and the check and the use name the same object ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R6, §R7). |
| Trusted wrappers | Each backend runs its wrapper only from an absolute path, and `PATH` is never read. Seatbelt runs the fixed path `/usr/bin/sandbox-exec` and nothing else: the API takes no candidate. Bubblewrap runs either the distribution Bubblewrap path `/usr/bin/bwrap`, accepted by path, or an additional verified Bubblewrap candidate that the caller adds. A candidate must pass the trust predicate before a probe executes it and again at launch. The predicate: a regular file, owned by root, not writable by group or others, not setuid or setgid, and executable; every directory above it a real directory, owned by root and not writable by group or others; no symlink at any level. |
| Availability | Bubblewrap is probed by applying a trivial sandbox, not by finding a binary. On macOS, Seatbelt is probed the same way; on other Unix targets it reports `NotMacos`. Landlock is different: its probe is the kernel's ABI number and applies nothing, so a Landlock refusal can still come at spawn. On macOS `seatbelt::probe()` checks whether this process is already sandboxed and tries the fixed wrapper from this process; `probe_once()` does it once and remembers the answer, a refusal included. The Seatbelt probe has no other-user option; the other-user probe belongs to Bubblewrap. |
| Deterministic output | The same inputs on the same filesystem give the same bytes, so a caller can golden them. |
| No ambient input | The crate reads no environment variable and discovers no directory ([STD-02](../../standards/STD-02-architecture-and-errors/STD-02.md) §R3). A home directory, a cache directory and every root arrive as arguments. |
| No output of its own | The crate does not log. What Orbit logs today becomes a value in the result. |

### 3.4 What the crate does not do

It does not run, wait for, stop or supervise the child; the caller hands the confined command to `cw-supervise` or to its own runner, as Orbit does. It does not decide which environment variables a child receives (the allowlist is the caller's) or configure its standard streams: for Bubblewrap and Seatbelt it clears the returned wrapper command (`env_clear()`) so the caller starts from an empty environment and applies only its allowlisted entries, never inheriting ambient parent variables by omission ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R10). It ships no list of credential paths, system paths, devices or tools ([decision](4_decisions.md#the-crate-ships-no-path-list)). It does not choose a backend for the caller: Orbit's choice between Landlock, Bubblewrap and Seatbelt per kind of child is Orbit's.

### 3.5 Dependencies

| Dependency | For | Note |
| --- | --- | --- |
| `cw-base` | the error's `Kind`, as in `cw-fs` and `cw-git` | |
| `cw-fs` | the private run directory and the atomic owner file | subject to the comparison in the [module map, section 7](specs/module-map.md#7-helpers-the-crate-copies) |
| `cw-supervise` | the bounded run of each apply probe | replaces `orbit_common::process::run_bounded_capped_typed` |
| `libc` | the Landlock syscalls, socket options, `pre_exec` work | already a workspace dependency |
| `regex` | the glob translation, and matching existing paths against a rule | new to the kit; goes through `deny.toml` in stage 1 |
| `getrandom` | the run directory's random name | already a workspace dependency |
| `thiserror` | the error type | already a workspace dependency |

`scripts/check-dependency-direction.sh` gains the row `cw-sandbox: cw-base cw-fs cw-supervise`. The crate depends on no Orbit crate and no serialization crate: the broker carries bytes.

The kit's sibling dependencies are written with a path and a version (`Cargo.toml:15–18`). A build from the repository uses the path and a build from crates.io uses the version, so the two can resolve to different code. [Section 7](#7-how-orbit-pins-the-crate) deals with that.

The crate needs `unsafe` for the syscalls, the socket options and four hooks that run between `fork` and `exec`: passing inherited descriptors, applying the Landlock ruleset, keeping a mount-source descriptor open across `exec` (`linux_sandbox/spawn.rs:31–48`), and dropping to another user for a probe (`linux_sandbox/probe.rs:122–138`). Each runs only async-signal-safe calls on values prepared before `fork`. The `unsafe` is confined to the modules that need it, each carrying the module-level `#![expect]` the kit's lint rules ask of an adapter.

## 4. The broker

The broker moves as a module of this crate, not a crate of its own, because its anchor is the sandbox: on Linux the pid namespace `bwrap` created, on macOS the `sandbox-exec` process the caller spawned. The [broker contract](specs/broker.md) states the boundary, the fate of a connection at each step, the surface and the guarantees. In short:

- **Moves:** the run directory and its sweep, the frame and the request cap, the server with its bounds and timeouts, peer authentication and re-authentication, the client transport with its server-identity check.
- **Stays:** `BrokerRequest` and its schema version, the answer to a request that does not parse, the tables of brokered tools, the mapping from an Orbit error to a response code, the audit and which side owns a failure's row, the choice of timeouts, the `ORBIT_PLUGIN_BROKER` variable, and every caller.

The crate's server hands the handler bytes and takes bytes back. Two refusals are answered, a full broker and an oversized request, and the handler supplies their bytes. Every other failure closes the connection with no answer, so a peer that fails authentication learns nothing. Orbit's wire format is unchanged by the port.

## 5. Platforms

| Platform | Backends | Needs |
| --- | --- | --- |
| Linux | Landlock | a kernel with Landlock enabled. ABI 2 (5.19) to start, ABI 3 (6.2) when writes are confined, ABI 4 (6.7) for a TCP rule. A right is refused below its ABI. |
| Linux | Bubblewrap | `bwrap` at a trusted path and unprivileged user namespaces that the probe can use. Hosts that restrict them, as Ubuntu 24.04 does through AppArmor, need the host's own allowance. |
| Linux | broker | `/proc`, and a Bubblewrap sandbox to anchor to. `SO_PEERPIDFD` (6.5) is used where present. |
| macOS | Seatbelt | `/usr/bin/sandbox-exec`, and a calling process that is not itself inside a Seatbelt sandbox, which the probe detects. |
| macOS | broker | a `sandbox-exec` process the caller spawned. |

No other target is supported. The renderers and `rule` compile wherever `std` does; nothing else is offered there.

The backends are not equivalent and the crate does not pretend they are. Landlock restricts reads to what is granted. Bubblewrap over the host root restricts writes and hides what is masked, and leaves the rest of the host readable. Seatbelt does either, by the profile's starting clause; its masks close a path and do not hide that it is there. The network differs most: Landlock can refuse TCP bind and connect, or allow one connect port; Bubblewrap as Orbit runs it shares the host network; Seatbelt offers none, loopback or any.

## 6. The staged port

### 6.1 One stage

Every stage has the same tasks and the same order of events.

1. **Port** (a task in `ws_satellites`). The stage's modules land on `agent-main` with their tests, docs and example. The task records, for each file, the Orbit file and commit it came from and what was replaced at its edge. `make ci-fast`, `make ci-lint` and CI on Linux and macOS pass. The head of that work is the stage's **candidate**. A candidate depends only on published versions of its sibling crates; if the stage had to change a sibling, that sibling is released with it.
2. **Review of the crate.** A different model reviews the candidate against the stage's guarantees ([section 8](#8-security-review-per-stage)).
3. **Switch, as a draft** (a task in `ws_orbit`). Orbit's modules are replaced by calls on the crate and Orbit's copies of the moved code are deleted, in one pull request pinned to the candidate ([section 7](#7-how-orbit-pins-the-crate)). Every gate in [section 6.2](#62-orbits-gates-by-platform) must pass on the draft's head, with no golden changed. The same pull request updates what Orbit's own rules tie to such a change: `ARCHITECTURE.md` and `docs/architecture/` for the new dependency (Orbit `AGENTS.md:15`), the design folder `docs/design/policy-sandbox`, and the test commands in the Linux sandbox runbook.
4. **Review of the switch.** A different model reviews the Orbit diff: nothing that stays was moved, nothing that moved was changed, and no gate lost its tests.
5. **Release.** The operator publishes the candidate. This is the only step that cannot be undone, which is why steps 2 to 4 come first.
6. **Re-pin and prove again.** The draft's dependency becomes the published version. The lockfile and source change is reviewed, and every gate in section 6.2 is run again on the new head, the macOS run included. What was proved in step 3 was the repository's build; this proves the published one.
7. **Land.**

Until step 7, Orbit runs its own code and nothing about it has changed. After step 7, reverting one Orbit pull request restores Orbit's copy. At no point does Orbit's `agent-main` hold a half-moved module.

Orbit-side tasks belong to the Orbit workspace's owner. This design lists them; it does not staff them.

### 6.2 Orbit's gates, by platform

A switch passes every gate below on its draft head. They do not all run by themselves on a pull request, so the last column says when each runs, and the record of a switch names the CI job or the command that ran each one, with the commit it ran on. Read at `77e31a430b`.

| Platform | Gate | Where | Covers | Runs |
| --- | --- | --- | --- | --- |
| any | `make goldens` | `Makefile:227` | the `bwrap` argument and SBPL goldens, byte for byte | by hand: no workflow calls it. The golden tests are also ordinary tests of `orbit-exec` and `orbit-core` and run with those crates. |
| Linux | the test shards | `ci.yml:1520–1536` | the tests of the crates in the change's scope | on a pull request, only the affected crates and four that always run: `orbit-auth`, `orbit-exec`, `orbit-policy`, `orbit-store` (`scripts/ci/ci-test-affected.py:208`) |
| Linux | Linux sandbox/policy enforcement gate | `ci.yml:1587` | the ignored `linux_sandbox::` tests in `orbit-exec`'s `sandbox` test binary, under real Bubblewrap (:1603–1605) | on every pull request, because `orbit-exec` is always in scope |
| Linux | Linux Landlock ruleset gate | `ci.yml:1615` | `linux_landlock::tests::ruleset::` and the fetch ruleset test, with the kernel capability required; fails on an empty selection | on every pull request, for the same reason |
| Linux | Linux plugin build sandbox gate | `ci.yml:1659` | the two native plugin-build tests, with the capability required; fails unless it selects exactly two | when `orbit-core` is in scope (:1660) |
| Linux | `orbit-cli`'s `plugin_broker_sandbox` and `github_broker_sandbox` | `crates/orbit-cli/tests/tool/` | the brokered tools from inside a real Bubblewrap sandbox | with the shards when `orbit-cli` is in scope; no workflow names them, and `orbit-cli` is not one of the four. Otherwise by name, by hand. |
| macOS | Run orbit-exec sandbox tests (real sandbox-exec) | `ci-macos.yml:168` | the macOS goldens and enforcement tests, with `ORBIT_REQUIRE_SANDBOX_EXEC=1` | by manual dispatch |
| macOS | Run brokered plugin backend confinement tests | `ci-macos.yml:200` | `orbit-tools` `plugin_admission::brokered` | by manual dispatch |
| macOS | Run orbit-core sandbox and blocked-recovery tests | `ci-macos.yml:208` | `orbit-core` and `orbit-runtime` sandbox tests | by manual dispatch |
| macOS | Run agent-call broker tests (real sandbox-exec) | `ci-macos.yml:224` | `orbit-runtime --lib plugin::broker`: peer credentials and the ancestry walk | by manual dispatch |

The macOS workflow runs only on pushes to `main` and `agent-main` and by manual dispatch (`ci-macos.yml:10–13`). For a draft it is dispatched by hand, and the run counts only if its commit is the draft's head.

Two of these select tests by the path of a unit test that a stage moves: the Landlock ruleset gate and the macOS broker step. A switch never deletes or empties such a gate. It keeps a test in Orbit under that selection that drives the real kernel through the crate, or retargets the selection in the same pull request ([STD-04](../../standards/STD-04-testing-and-verification/STD-04.md) §R10). The Landlock gate checks its own count. The macOS broker step is a `cargo test` filter with no count check of its own; Orbit's `scripts/ci/check-ci-macos.sh` reads the workflow's filters when a crate test file or the workflow changes (`scripts/ci/ci-test-affected.py:210–214`). The review of stage 2's switch confirms that check ran and compares the number of tests the step ran before and after.

The two `orbit-cli` broker suites have no step on macOS, and `github_broker_sandbox` is Linux only. Stage 2's switch names the command that runs `plugin_broker_sandbox` on macOS, or records that nothing does.

Orbit also names some of these tests outside its workflows: a contract test spells out `plugin::broker::tests::sandbox` as an evidence command (`crates/orbit-types/tests/contracts/workflow/host_evidence.rs:216`). A switch that moves or renames a test searches Orbit for its path and updates every use.

### 6.3 The stages

| Stage | Moves | Orbit code that switches | Why here |
| --- | --- | --- | --- |
| 1. Landlock | `rule`, `path`, `fd`, `landlock` | the plugin backend in `orbit-tools/src/plugin/backend/` and `plugin/build/plan.rs`; the two callers of the TCP-only ruleset, `build_sandbox/linux.rs:197` and `build_sandbox/script.rs:690`; the rule expansion in `linux_sandbox/` | The least entangled part: `linux_landlock/` already names no Orbit policy type. It sets up the crate, its error, its real-kernel tests and Orbit's first kit pin on the smallest change. |
| 2. Broker | `process`, `broker` | `orbit-runtime/src/host/plugin/broker/` | Independent of the profile compilers, and the part the order names. It is the heaviest review, so it goes while the crate is still small. |
| 3. Seatbelt | `seatbelt` | `orbit-exec/src/macos_sandbox/` and `build_sandbox/macos.rs` | The smaller of the two compilers. It proves the clause-and-assembler split on one platform before the larger one. |
| 4. Bubblewrap | `bwrap` | `orbit-exec/src/linux_sandbox/` and `build_sandbox/linux.rs` | The largest part and the one every Linux agent run depends on. It goes last, on a rule grammar two stages have already exercised. |

The folder's `stage` follows the work: `building` since the first task below was approved, and `shipped` when stage 4's switch has landed, in the change that also updates the README's row.

**The switches land before Orbit 1.0.0.** The operator decided this on 2026-12-23. It replaces his condition of 2026-12-19, that no switch lands before that release. The four ports and their security reviews are done, and the crate is released as `0.1.0` with all four stages.

Orbit's own modules can have changed since the ports read them, so Orbit's current sandbox code is compared with the crate first. A fix the crate lacks is brought into it under its own security review and released before the switch that needs it. Each switch after the first follows the switch before it, as the dependencies in section 6.4 record. Each port records the Orbit commit it read, and a switch task still starts by comparing the Orbit files it replaces, at its own base, with the code the crate holds; a difference is reviewed in that task.

### 6.4 Tasks to file, in order

Filed on 2026-12-19, after the approval. Each carries the tag `process-sandbox` and is a child of the epic ORB-38893. In `ws_satellites` each port depends on the review before it and each review on its port. In `ws_orbit` each switch depends on its stage's review and on the switch before it. ORB-18147 was closed as superseded when task 1 was filed, with a pointer to this folder; its two requirements, port without redesign and byte-identical goldens, are section 1 of this design.

| # | Id | Workspace | Task | Done when |
| --- | --- | --- | --- | --- |
| 1 | ORB-38923 | `ws_satellites` | Create `cw-sandbox` with `rule`, `path`, `fd` and `landlock` | candidate green on Linux and macOS CI, with Landlock tests that run on the Linux job and cannot skip; README row, crate README and example; dependency-direction row; `regex` admitted |
| 2 | ORB-38924 | `ws_satellites` | Security review of the stage 1 candidate | the review record of section 8 is on the task |
| 3 | ORB-38925 | `ws_orbit` | Switch the plugin backend, both callers of the TCP-only ruleset and the rule expansion onto `cw-sandbox` | draft green on every section 6.2 gate against the candidate, with the Landlock ruleset gate still selecting tests; the glob and physical-path parity tests added; green again at the published version; landed |
| 4 | ORB-38926 | `ws_satellites` | Add `process` and `broker` | candidate green, with the namespace anchor tested against a pid namespace the test creates and the ancestor anchor against a real `sandbox-exec`; every item in the [contract's section 8](specs/broker.md#8-to-establish-in-stage-2) is a test or a recorded gap |
| 5 | ORB-38927 | `ws_satellites` | Security review of the stage 2 candidate | as task 2 |
| 6 | ORB-38930 | `ws_orbit` | Switch the plugin broker onto `cw_sandbox::broker` | draft green on every section 6.2 gate, with the macOS broker step still selecting tests and the macOS command for `plugin_broker_sandbox` named; green again at the published version; landed |
| 7 | ORB-38928 | `ws_satellites` | Add `seatbelt` | candidate green, with Seatbelt tests that run on the macOS job and cannot skip, including a profile with a read deny, a caller re-allow between the clauses and a writable ancestor |
| 8 | ORB-38931 | `ws_satellites` | Security review of the stage 3 candidate | as task 2 |
| 9 | ORB-38933 | `ws_orbit` | Switch the macOS profiles onto `cw_sandbox::seatbelt` | draft green with the macOS goldens byte-identical, and a golden fixture that has a read deny, the provider re-allow and a writable ancestor together; green again at the published version; landed |
| 10 | ORB-38929 | `ws_satellites` | Add `bwrap` | candidate green, with Bubblewrap tests that run on the Linux job and cannot skip |
| 11 | ORB-38932 | `ws_satellites` | Security review of the stage 4 candidate | as task 2 |
| 12 | ORB-38934 | `ws_orbit` | Switch the Linux profiles onto `cw_sandbox::bwrap` | draft green with the Linux goldens byte-identical, for a direct invocation and for a managed worktree, and both rows of `direct_invocation_policy_table` unchanged and passing; green again at the published version; landed |
| 13 | ORB-38935 | `ws_satellites` | Close the port | this folder marked shipped, the README's row naming the crate, follow-ups from the reviews filed |

The releases between them are the operator's and are not tasks.

## 7. How Orbit pins the crate

Orbit's crates are never published and the kit's are: every adopter pins exact crates.io versions (`cw-fs = "=0.1.0"` in canon, formation, limbus and constellation-cli), and Orbit's `deny.toml` refuses unknown registries and unknown git sources. Orbit follows the same rule: on its `agent-main` it depends on one exact version of `cw-sandbox` from crates.io and nothing else.

The one exception is the draft in step 3. It names the candidate by git revision, with a `deny.toml` allowance for that source on the draft's branch only, so that Orbit's gates run against the exact commit before it is published. A git pin never lands.

A git pin and a registry pin are not the same build. From git, `cw-sandbox` takes `cw-base`, `cw-fs` and `cw-supervise` from the same commit of the repository; from crates.io it takes their published versions. Two rules close that gap. The candidate may not rely on an unreleased change in a sibling (step 1), and the gates are run a second time at the published version, with the lockfile change reviewed, before anything lands (step 6).

The plan was one release per stage. The crate was instead released once with all four stages, as `0.1.0`. Each switch pins the exact published version that holds the code it was compared with; where a task names `0.1.0` to `0.4.0` by stage, it means that version. The [decision on releases](4_decisions.md#one-release-per-stage-proved-before-it-is-published) gives the alternatives and what changed.

## 8. Security review per stage

Every stage moves code on a trust boundary, so each owes the review [STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R26 requires, twice: on the candidate and on the Orbit switch. The reviewer is a different model from the author. The record goes on the review task and names the revision, the reviewer, and for each guarantee below the expected behaviour, the evidence (a test by name, or a file and line) and any gap left open. A guarantee with no evidence blocks the release.

Known gaps are listed so that a review confirms them as carried over unchanged, and does not mistake them for regressions or pass over them.

| Stage | Guarantees to review | Known gaps, carried from Orbit |
| --- | --- | --- |
| 1. Landlock | A right the ABI cannot hold is refused before any directory is created, never dropped. The ruleset is built in the parent; the child runs only `prctl(PR_SET_NO_NEW_PRIVS)` and `landlock_restrict_self`. A read deny under a read root holds through the carve-out, including against a caller's carved host grant that names the denied tree. An uncarved grant is added exactly as given. A write root is created without following a link and returned as a physical path. TCP bind and connect are refused when asked for. The TCP-only ruleset allows connect to its one port and nothing else, and no bind. Only the listed descriptors reach the child, at the listed numbers, and the ruleset descriptor is moved clear of them first. | No UDP rule (ABI 10), no device-ioctl rule (ABI 5), no signal or abstract-socket scope (ABI 6). The carve-out walks directories eagerly and without a bound. The probe is an ABI number, not an applied ruleset. |
| 2. Broker | The eight guarantees of the [broker contract](specs/broker.md#5-guarantees), and its [table of what happens to a connection](specs/broker.md#3-what-happens-to-a-connection) row by row: which failures are silent and which two are answered. Identity comes from the kernel and nothing the peer sends (§R1). An incomplete frame is closed before dispatch (§R18). The run directory is owner-only (§R8). The directory name comes from the system's random source. Cancellation reaches the handler on peer close, extra input and shutdown. The client reads a response after a failed send, bounds the whole exchange only when given a deadline, and reports the stage that failed. Cleanup: who removes a run directory on each failure path. | No bearer token, by design. No boundary against an unconfined process of the same user (§R5). No server-side response cap. No time limit on the handler. A run directory with no owner record is never swept. The items in the [contract's section 8](specs/broker.md#8-to-establish-in-stage-2). |
| 3. Seatbelt | `sandbox-exec` is taken from `/usr/bin/sandbox-exec` only, and a caller cannot add a candidate. Every path the crate writes into a profile is physical and escaped. The three rule clauses emit in the caller's order, so a read deny placed after a caller's re-allow still denies. A scoped write rule whose physical path leaves its scope is refused. A denied path's writable ancestors are pinned, counting the caller's scratch roots as writable, so it cannot be renamed aside. A refused apply, or a caller already inside a sandbox, makes the backend unavailable and never runs the child unconfined. The returned wrapper command starts from `env_clear()` and passes no environment values in `argv`, so omitted parent variables never reach the child unless the caller adds them. | `sbpl_escape` escapes `\` and `"` only; the review establishes whether any other byte in a path can end a string literal. Text passed to `raw` is unchecked. A name created after the profile is compiled gets no pin. No port rules. |
| 4. Bubblewrap | A caller-added Bubblewrap candidate must pass the trust predicate of [the trusted-wrappers row, section 3.3](#33-what-every-clause-does): root-owned, not group- or world-writable, not setuid or setgid, executable, with every directory above it root-owned and not group- or world-writable and no symlink on the way. It is checked before a probe executes it and again at launch. The distribution's `/usr/bin/bwrap` is accepted by path. The host root is read-only and `/tmp`, `/dev` and `/proc` are private. A deny inside an allow holds, with narrow re-allows in rule order, through symlinks. For a direct invocation, a deny that overlaps a writable root and cannot be mounted is refused, as is one that matches a dangling link, while an absent deny outside every writable root compiles with no mount; both rows of Orbit's `direct_invocation_policy_table` (`crates/orbit-exec/tests/sandbox/linux_sandbox.rs:1294`) are the evidence. For a guarded run the same denies are reported, and the reported expansion is the one the mounts were made from. A path to hide with a grant inside it, or reachable through an alias, refuses the plan. A bind by descriptor mounts the object whose device and inode were recorded, and each such descriptor reaches `bwrap` at the number its argument names. Directories the plan creates are private. A failed probe is a refusal, and a probe run as another user drops groups, gid and uid before `bwrap` starts. A render-only plan cannot be launched. The returned wrapper command starts from `env_clear()` and passes no environment values in `argv`, so omitted parent variables never reach the child unless the caller adds them. | `/usr/bin/bwrap` is trusted by path with no ownership check. The network is shared with the host. No seccomp filter and no capability drop beyond `bwrap`'s own. The polite stop reaches `bwrap` and not the program ([section 10](#10-limits)). |

A gap the operator wants closed becomes a task of its own after the stage's switch, per [section 1](#1-the-method).

## 9. Tests in satellites

- **Clauses and renderers** are tested through the public API on both CI hosts, with goldens for the rendered `bwrap` arguments and SBPL ([STD-04](../../standards/STD-04-testing-and-verification/STD-04.md) §R1).
- **Enforcement** is tested with real children: a confined child tries the read, the write, the connect or the broker call, and the test asserts on what the kernel did. These need a capability a developer's machine may lack. They skip visibly where it is missing and run in a CI mode where a skip fails (STD-04 §R8, §R10): the Linux job for Landlock, Bubblewrap and the namespace anchor, the macOS job for Seatbelt and the ancestor anchor. The Linux job installs `bubblewrap` and applies the user-namespace allowance Orbit's own CI applies (`scripts/ci/ci-probe-bubblewrap.sh`).
- **Launch environment.** For both wrapper backends (Bubblewrap on the Linux job and Seatbelt on the macOS job), an enforcement test runs inside an isolated child driver process (so the shared test process's environment is never mutated, [STD-04](../../standards/STD-04-testing-and-verification/STD-04.md) §R6, and no host variable is assumed, [STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R20) with a synthetic parent variable present that the caller omits from the confined command's allowlist, alongside an explicit allowlisted variable. The confined child (such as `/usr/bin/env`) must see the allowlisted variable and never the omitted parent variable, verifying that a caller-cleared environment stays cleared through both wrapper launches. (Stage 3's `the_child_sees_only_the_environment_the_caller_sets` in `crates/cw-sandbox/tests/seatbelt_enforce.rs` currently checks the ambient test environment, filtering `__CF_USER_TEXT_ENCODING=`, without injecting a synthetic omitted parent variable in an isolated driver process; stage 4 adds the Bubblewrap test and stage 3's test should match.)
- **Wrapper trust** is tested through the public API. A caller-added Bubblewrap candidate is refused before a probe executes it and again at launch, for each clause of the trust predicate: not a regular file, not owned by root, writable by group or others, setuid or setgid, not executable, a directory above it that is not a real directory, not owned by root or writable by group or others, and a symlink at any level. The owner and mode clauses are tested on the pure predicate with explicit uids and modes, as Orbit's `ownership_refusal` tests do, so no test depends on who runs it; path-level tests use files the test creates and cover the entry-kind and symlink clauses. The Linux job runs these tests, which cannot skip. The Seatbelt API takes no candidate, so its test checks that the wrapper it runs is `/usr/bin/sandbox-exec`.
- **Host state** is never touched: every test runs under temporary roots and passes its paths in ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R20). The crate reads no environment, which makes this the default.
- Native macOS CI runs on pull requests labeled `mac-ci` or by manual dispatch, not by source-content selection. Apply `mac-ci` to PRs touching `cw-sandbox` from the start; label changes alone do not start a job, so push or reopen the PR, or dispatch CI on the branch. Sandbox candidates require a successful native check for the exact candidate revision; skipped checks and successful branch pushes are not native evidence. Before tagging, dispatch on the exact release commit and verify the native direct job and its gate succeed. See [CI check selection](../../../README.md#development).

Orbit's integration suites and goldens stay in Orbit and are not copied: they are the oracle for the switch, and a second copy would drift.

## 10. Limits

- **Bubblewrap and the polite stop.** A stop signal sent to the child's process group reaches `bwrap`. `--die-with-parent` then kills the namespace's init and the kernel kills everything in the pid namespace, so the confined program gets no grace period. `--new-session` stays, as Orbit ships it. A caller that needs a graceful stop inside Bubblewrap must arrange it itself.
- **`sandbox-exec` is deprecated by Apple** and has no replacement a command-line tool can use. The crate depends on it for as long as Orbit does.
- **A sandbox narrows; it does not widen.** Inside an enclosing sandbox a backend can only take more away, and Seatbelt cannot be applied twice.
- **Descriptors the caller passes are the caller's.** A socket or file handed to the child is outside every rule here.
- **One user.** Nothing in the crate separates two unconfined processes of the same user ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R5).

## Task References

- ORB-38893: the epic for the port.
- ORB-38894: wrote this design.
- ORB-18147: asked for the rule-list seam and the byte-identical goldens this design keeps; closed as superseded when ORB-38923 was filed.
- ORB-38923, ORB-38926, ORB-38928, ORB-38929: port stages 1 to 4 into the crate.
- ORB-38924, ORB-38927, ORB-38931, ORB-38932: review the security guarantees of each stage's candidate.
- ORB-38925, ORB-38930, ORB-38933, ORB-38934: switch Orbit onto each stage, before Orbit 1.0.0.
- ORB-38935: closes the port.
