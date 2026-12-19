---
title: cw-sandbox — Design
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-19
status: Draft
feature: process-sandbox
doc_role: design
summary: Which of Orbit's sandbox and broker code moves into cw-sandbox and which stays, the crate's surface and dependencies, the four stages with their tasks and gates, how Orbit pins the crate, and the security review each stage owes.
---

# cw-sandbox — Design

Not yet approved. The reasons are in the [overview](1_overview.md) and the choices in the [decisions](4_decisions.md). Facts about Orbit were read from its `agent-main` at `77e31a430b` on 2026-12-19; the [module map](specs/module-map.md) cites the file and line behind each one.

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
| Lists and protocol | The credential locations, provider directories, the host tool-state table, `fsProfile` resolution, the broker's request schema and tool tables, deferral notices, the bundled `bwrap`. | stays in Orbit |

The crate owns every clause and Orbit owns the choice and order of clauses. That is what keeps the goldens byte-identical without the crate learning Orbit's policy: Orbit's assembler still decides the order, and each clause emits what it emitted before. It is also what makes the crate usable alone, because the hard parts (a deny inside an allow, the rename-aside defence, escaping, the kernel peer check) are all clauses.

One type crosses the line. Orbit's resolved profile is two ordered lists of absolute globs (`ResolvedFsProfile { read, modify }`, `orbit-types/src/policy/policy_def.rs:196`). The crate's rule list is the same grammar, so each of Orbit's lists converts to it without loss, and the rule clauses of both backends take it as their input. ORB-18147 asked for exactly this seam.

Counted from the per-file verdicts, roughly half of the 11,400 non-test lines in the five parts move. That is an estimate; the [module map](specs/module-map.md) names every file.

## 3. The crate

### 3.1 Modules

| Module | Target | Holds | Stage |
| --- | --- | --- | --- |
| `rules` | any | the rule list: parse, last-match-wins evaluation, the glob translation, expansion against the filesystem | 1 |
| `path` | Unix | physical-path resolution with a missing tail; creating a write root one component at a time | 1 |
| `fd` | Unix | passing chosen descriptors to a child at fixed numbers | 1 |
| `landlock` | Linux | the ABI probe, grants, the carve-out algebra, the boundary, the ruleset writer | 1 |
| `process` | Linux, macOS | a process's start key and parent; on Linux the pid-namespace leader and its identity | 2 |
| `broker` | Linux, macOS | the run socket, the anchor, the server, the client exchange ([contract](specs/broker.md)) | 2 |
| `seatbelt` | macOS to run, any to render | the wrapper path, the apply probe, SBPL escaping and filters, the profile writer | 3 |
| `bwrap` | Linux to run, any to render | wrapper trust, the apply probe, the mountinfo reader, the plan writer | 4 |

A renderer builds on every target because Orbit renders Linux plans on other targets for its tests today (`linux_sandbox/root.rs:28`), and the crate's own golden tests then run on both CI hosts.

### 3.2 Writers

Each backend has one writer. A caller starts it, adds clauses in the order it wants them emitted, and ends with `confine`, which returns the changed command together with whatever must stay alive until the child has started.

```rust
// Linux, Landlock: grants in, a restricted child out.
let grants = landlock::Boundary { read, read_denies, read_exclusions, write, write_files, deny_tcp }
    .grants(&host_grants)?;
let confined = landlock::Ruleset::new(&grants, landlock::probe().require()?)?.confine(command)?;

// Linux, Bubblewrap: an argument list, clause by clause.
let mut plan = bwrap::Plan::host_readonly(bwrap::probe(&extra_wrappers).require()?)?;
plan.git_metadata(&worktree)?;
plan.rules(&modify, scope)?;
plan.mask(&hidden_dirs, &hidden_files)?;
plan.chdir(&cwd);
let confined = plan.confine(command)?;

// macOS, Seatbelt: SBPL text, clause by clause.
let mut profile = seatbelt::Profile::deny_default();
profile.raw(CALLER_PREAMBLE);
profile.rules(&read, &modify)?;
profile.pin_denied_ancestors(&modify)?;
profile.network(seatbelt::Network::Loopback);
let confined = profile.confine(command)?;

let (command, _held) = confined.into_command();
```

The names are the proposal; each stage's port fixes the ones it ships, and the [module map](specs/module-map.md) lists the Orbit function behind each clause. Three points are fixed now:

- **Deny by default is a starting clause.** `bwrap::Plan::empty_root` and `seatbelt::Profile::deny_default` come from Orbit's build profiles (`build_sandbox/linux.rs:56`, `build_sandbox/macos.rs:54`). `Plan::host_readonly` is the agent posture: the host readable, less what is masked.
- **`seatbelt::Profile::raw` exists.** Orbit's assembler writes its own SBPL between the crate's clauses. Text passed to `raw` is the caller's responsibility; every path the crate itself writes is resolved and escaped.
- **`confine` hands back a guard.** A Landlock ruleset descriptor and the descriptors a `bwrap` argument names must stay open until the child starts. The guard holds them, and dropping it early is the one misuse the type cannot prevent.

### 3.3 What every clause does

| Rule | How |
| --- | --- |
| Fail closed | A right the kernel's Landlock ABI cannot hold, a wrapper that fails its probe, a path that cannot be resolved: each is an error before spawn. There is no weaker mode and no best-effort flag. |
| Physical paths | A path is resolved to its physical location before it is compiled, and the check and the use name the same object ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R6, §R7). |
| Trusted wrappers | `bwrap` and `sandbox-exec` are taken from fixed absolute paths. A caller may add a candidate, which must be root-owned and not writable by group or others. `PATH` is never read. |
| Probe by applying | Available means a trivial sandbox applied on this host, not a binary on disk. The outcome is cached for the process as Orbit caches it today, and a caller can ask for a fresh probe. |
| Deterministic output | The same inputs on the same filesystem give the same bytes, so a caller can golden them. |
| No ambient input | The crate reads no environment variable and discovers no directory ([STD-02](../../standards/STD-02-architecture-and-errors/STD-02.md) §R3). A home directory, a cache directory and every root arrive as arguments. |
| No output of its own | The crate does not log. What Orbit logs today becomes a value in the result. |

### 3.4 What the crate does not do

It does not run, wait for, stop or supervise the child; the caller hands the confined command to `cw-supervise` or to its own runner, as Orbit does. It does not build the child's environment. It ships no list of credential paths, system paths or tools ([decision](4_decisions.md#the-crate-ships-no-path-list)). It does not choose a backend for the caller: Orbit's choice between Landlock, Bubblewrap and Seatbelt per kind of child is Orbit's.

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

The crate needs `unsafe` for the syscalls, the socket options and two `pre_exec` hooks. Each hook runs only async-signal-safe calls on descriptors opened before `fork`. The `unsafe` is confined to the modules that need it, each carrying the module-level `#![expect]` the kit's lint rules ask of an adapter.

## 4. The broker

The broker moves as a module of this crate, not a crate of its own, because its anchor is the sandbox: on Linux the pid namespace `bwrap` created, on macOS the `sandbox-exec` process the caller spawned. The [broker contract](specs/broker.md) states the boundary, the surface and the guarantees. In short:

- **Moves:** the run directory and its sweep, the frame and its cap, the server with its bounds and timeouts, peer authentication and re-authentication, the client transport with its server-identity check.
- **Stays:** `BrokerRequest` and its schema version, the tables of brokered tools, the mapping from an Orbit error to a response code, the audit, the `ORBIT_PLUGIN_BROKER` variable, and every caller.

The crate's server hands the handler bytes and takes bytes back. The handler also renders the response for each refusal the crate makes before dispatch, so Orbit's wire format is unchanged by the port.

## 5. Platforms

| Platform | Backends | Needs |
| --- | --- | --- |
| Linux | Landlock | a kernel with Landlock enabled. ABI 2 (5.19) to start, ABI 3 (6.2) for a boundary with writes, ABI 4 (6.7) for the TCP rule. A right is refused below its ABI. |
| Linux | Bubblewrap | `bwrap` at a trusted path and unprivileged user namespaces that the probe can use. Hosts that restrict them, as Ubuntu 24.04 does through AppArmor, need the host's own allowance. |
| Linux | broker | `/proc`, and a Bubblewrap sandbox to anchor to. `SO_PEERPIDFD` (6.5) is used where present. |
| macOS | Seatbelt | `/usr/bin/sandbox-exec`, and a calling process that is not itself inside a Seatbelt sandbox, which the probe detects. |
| macOS | broker | a `sandbox-exec` process the caller spawned. |

No other target is supported. The renderers and `rules` compile wherever `std` does; nothing else is offered there.

The backends are not equivalent and the crate does not pretend they are. Landlock restricts reads to what is granted. Bubblewrap over the host root restricts writes and hides what is masked, and leaves the rest of the host readable. Seatbelt does either, by the profile's starting clause. The network differs most: Landlock can refuse TCP bind and connect; Bubblewrap as Orbit runs it shares the host network; Seatbelt offers none, loopback or any.

## 6. The staged port

### 6.1 One stage

Every stage has the same two tasks and the same order of events.

1. **Port** (a task in `ws_satellites`). The stage's modules land on `agent-main` with their tests, docs and example. The task records, for each file, the Orbit file and commit it came from and what was replaced at its edge. `make ci-fast`, `make ci-lint` and CI on Linux and macOS pass. The head of that work is the stage's **candidate**.
2. **Review of the crate.** A different model reviews the candidate against the stage's guarantees ([section 8](#8-security-review-per-stage)).
3. **Switch, as a draft** (a task in `ws_orbit`). Orbit's modules are replaced by calls on the crate and Orbit's copies of the moved code are deleted, in one pull request pinned to the candidate ([section 7](#7-how-orbit-pins-the-crate)). Orbit's gates must pass on it: `make goldens` with no golden changed, the Linux sandbox, Landlock ruleset and plugin-build sandbox gates in `ci.yml`, and the `macos-sandbox` job in `ci-macos.yml`. That workflow runs on pushes to `main` and `agent-main` and not on pull requests, so it is dispatched by hand for the draft's head, and the stage does not proceed without that run. Orbit's own design folder, `docs/design/policy-sandbox`, is updated in the same pull request.
4. **Review of the switch.** A different model reviews the Orbit diff: nothing that stays was moved, nothing that moved was changed.
5. **Release.** The operator publishes the candidate. This is the only step that cannot be undone, which is why steps 2 to 4 come first.
6. **Switch, landed.** The draft is re-pinned to the published version and lands.

Until step 6, Orbit runs its own code and nothing about it has changed. After step 6, reverting one Orbit pull request restores Orbit's copy. At no point does Orbit's `agent-main` hold a half-moved module.

Orbit-side tasks belong to the Orbit workspace's owner. This design lists them; it does not staff them.

### 6.2 The stages

| Stage | Moves | First Orbit consumer | Why here |
| --- | --- | --- | --- |
| 1. Landlock | `rules`, `path`, `fd`, `landlock` | the plugin backend in `orbit-tools/src/plugin/backend/`, and the build fetch ruleset | The least entangled part: `linux_landlock/` already names no Orbit policy type. It sets up the crate, its error, its real-kernel tests and Orbit's first kit pin on the smallest change. |
| 2. Broker | `process`, `broker` | `orbit-runtime/src/host/plugin/broker/` | Independent of the profile compilers, and the part the order names. It is the heaviest review, so it goes while the crate is still small. |
| 3. Seatbelt | `seatbelt` | `orbit-exec/src/macos_sandbox/` and `build_sandbox/macos.rs` | The smaller of the two compilers. It proves the clause-and-assembler split on one platform before the larger one. |
| 4. Bubblewrap | `bwrap` | `orbit-exec/src/linux_sandbox/` and `build_sandbox/linux.rs` | The largest part and the one every Linux agent run depends on. It goes last, on a rule grammar two stages have already exercised. |

After stage 4 the feature's committed scope is done: this folder's stage moves to built, the README's row names the crate, and ORB-18147 is closed as superseded.

### 6.3 Tasks to file, in order

Filed only after the operator approves this design. Each carries the tag `process-sandbox`.

| # | Workspace | Task | Done when |
| --- | --- | --- | --- |
| 1 | `ws_satellites` | Create `cw-sandbox` with `rules`, `path`, `fd` and `landlock` | candidate green on Linux and macOS CI, with Landlock tests that run on the Linux job and cannot skip; README row, crate README and example; dependency-direction row; `regex` admitted |
| 2 | `ws_satellites` | Security review of the stage 1 candidate | the review record of section 8 is on the task |
| 3 | `ws_orbit` | Switch the plugin backend and the fetch ruleset onto `cw-sandbox` | draft green against the candidate; the glob and physical-path parity tests added; then landed on the release |
| 4 | `ws_satellites` | Add `process` and `broker` | candidate green, with the namespace anchor tested against a pid namespace the test creates; every item in the [contract's section 7](specs/broker.md#7-to-establish-in-stage-2) is a test or a recorded gap |
| 5 | `ws_satellites` | Security review of the stage 2 candidate | as task 2 |
| 6 | `ws_orbit` | Switch the plugin broker onto `cw_sandbox::broker` | draft green, including `plugin_broker_sandbox` and `github_broker_sandbox` on both platforms; then landed |
| 7 | `ws_satellites` | Add `seatbelt` | candidate green, with Seatbelt tests that run on the macOS job and cannot skip |
| 8 | `ws_satellites` | Security review of the stage 3 candidate | as task 2 |
| 9 | `ws_orbit` | Switch the macOS profiles onto `cw_sandbox::seatbelt` | draft green with the macOS goldens byte-identical; then landed |
| 10 | `ws_satellites` | Add `bwrap` | candidate green, with Bubblewrap tests that run on the Linux job and cannot skip |
| 11 | `ws_satellites` | Security review of the stage 4 candidate | as task 2 |
| 12 | `ws_orbit` | Switch the Linux profiles onto `cw_sandbox::bwrap` | draft green with the Linux goldens byte-identical; then landed |
| 13 | `ws_satellites` | Close the port | this folder marked built, ORB-18147 closed as superseded, follow-ups from the reviews filed |

The four releases between them are the operator's and are not tasks.

## 7. How Orbit pins the crate

Orbit's crates are never published and the kit's are: every adopter pins exact crates.io versions (`cw-fs = "=0.1.0"` in canon, formation, limbus and constellation-cli), and Orbit's `deny.toml` refuses unknown registries and unknown git sources. Orbit follows the same rule: on its `agent-main` it depends on `cw-sandbox = "=0.N.0"` from crates.io and nothing else.

The one exception is the draft in step 3. It names the candidate by git revision, with a `deny.toml` allowance for that source on the draft's branch only, so that Orbit's whole gate set runs against the exact commit before it is published. Step 6 replaces the revision with the version and removes the allowance. A git pin never lands.

Each stage is one release: `0.1.0` after stage 1 through `0.4.0` after stage 4, each adding modules and, while the crate is below `1.0`, free to correct the previous stage's surface. The [decision on releases](4_decisions.md#one-release-per-stage-proved-before-it-is-published) gives the alternative.

## 8. Security review per stage

Every stage moves code on a trust boundary, so each owes the review [STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R26 requires, twice: on the candidate and on the Orbit switch. The reviewer is a different model from the author. The record goes on the review task and names the revision, the reviewer, and for each guarantee below the expected behaviour, the evidence (a test by name, or a file and line) and any gap left open. A guarantee with no evidence blocks the release.

Known gaps are listed so that a review confirms them as carried over unchanged, and does not mistake them for regressions or pass over them.

| Stage | Guarantees to review | Known gaps, carried from Orbit |
| --- | --- | --- |
| 1. Landlock | A right the ABI cannot hold is refused, never dropped. The ruleset is built in the parent; the child runs only `prctl(PR_SET_NO_NEW_PRIVS)` and `landlock_restrict_self`. A read deny under a read root holds through the carve-out. A write root is created without following a link and returned as a physical path. TCP bind and connect are refused when asked for. Only the listed descriptors reach the child, at the listed numbers, with the two hooks in a safe order. | No UDP rule (ABI 10), no device-ioctl rule (ABI 5), no signal or abstract-socket scope (ABI 6). The carve-out walks directories eagerly and without a bound. |
| 2. Broker | The eight guarantees of the [broker contract](specs/broker.md#4-guarantees). Identity comes from the kernel and nothing the peer sends (§R1). A bad frame is refused before dispatch (§R18). The run directory is owner-only (§R8). The directory name comes from the system's random source (§R25). | No bearer token, by design. No boundary against an unconfined process of the same user (§R5). The items in the [contract's section 7](specs/broker.md#7-to-establish-in-stage-2). |
| 3. Seatbelt | `sandbox-exec` is taken from `/usr/bin` only. Every path the crate writes into a profile is physical and escaped. Clause order preserves last-match-wins, so a deny after an allow still denies. A denied path's writable ancestors are pinned, so it cannot be renamed aside. A refused apply, or a caller already inside a sandbox, makes the backend unavailable and never runs the child unconfined. | `sbpl_escape` escapes `\` and `"` only; the review establishes whether any other byte in a path can end a string literal. Text passed to `raw` is unchecked. No port rules. |
| 4. Bubblewrap | The wrapper comes from a trusted path, and a caller-added candidate must be root-owned and not group- or world-writable. The host root is read-only and `/tmp`, `/dev` and `/proc` are private. A deny inside an allow holds, with narrow re-allows in rule order, through symlinks. A mask hides the content, and no alias or bind exposes a masked path. A bind named by descriptor mounts the object that was checked. Directories the plan creates are private. A failed probe is a refusal. | `/usr/bin/bwrap` is trusted by path with no ownership check. The network is shared with the host. No seccomp filter and no capability drop beyond `bwrap`'s own. The polite stop reaches `bwrap` and not the program ([section 10](#10-limits)). |

A gap the operator wants closed becomes a task of its own after the stage's switch, per [section 1](#1-the-method).

## 9. Tests in satellites

- **Clauses and renderers** are tested through the public API on both CI hosts, with goldens for the rendered `bwrap` arguments and SBPL ([STD-04](../../standards/STD-04-testing-and-verification/STD-04.md) §R1).
- **Enforcement** is tested with real children: a confined child tries the read, the write, the connect or the broker call, and the test asserts on what the kernel did. These need a capability a developer's machine may lack. They skip visibly where it is missing and run in a CI mode where a skip fails (STD-04 §R8, §R10): the Linux job for Landlock, Bubblewrap and the namespace anchor, the macOS job for Seatbelt and the ancestor anchor. The Linux job installs `bubblewrap` and applies the user-namespace allowance Orbit's own CI applies (`scripts/ci/ci-probe-bubblewrap.sh`).
- **Host state** is never touched: every test runs under temporary roots and passes its paths in ([STD-03](../../standards/STD-03-concurrency-and-process-safety/STD-03.md) §R20). The crate reads no environment, which makes this the default.
- The `changes` job in `.github/workflows/ci.yml` already sends anything that mentions a platform, `unsafe` or `libc` to the macOS job as well, so the crate's changes run on both.

Orbit's integration suites and goldens stay in Orbit and are not copied: they are the oracle for the switch, and a second copy would drift.

## 10. Limits

- **Bubblewrap and the polite stop.** A stop signal sent to the child's process group reaches `bwrap`. `--die-with-parent` then kills the namespace's init and the kernel kills everything in the pid namespace, so the confined program gets no grace period. `--new-session` stays, as Orbit ships it. A caller that needs a graceful stop inside Bubblewrap must arrange it itself.
- **`sandbox-exec` is deprecated by Apple** and has no replacement a command-line tool can use. The crate depends on it for as long as Orbit does.
- **A sandbox narrows; it does not widen.** Inside an enclosing sandbox a backend can only take more away, and Seatbelt cannot be applied twice.
- **Descriptors the caller passes are the caller's.** A socket or file handed to the child is outside every rule here.
- **One user.** Nothing in the crate separates two unconfined processes of the same user ([STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R5).

## Task References

- ORB-38893: the epic for the port.
- ORB-38894: writes this design.
- ORB-18147: asked for the rule-list seam and the byte-identical goldens this design keeps; superseded by the tasks in section 6.3.
