---
title: cw-sandbox — Design
owner: claude
created_date: 2026-12-04
updated_date: 2026-12-11
status: Draft
feature: process-sandbox
doc_role: design
summary: What a cw-sandbox crate owns, the rules every backend follows, its API, how it meets cw-supervise, what stays with Orbit, and what v1 leaves out.
---

# cw-sandbox — Design

A proposal, not yet approved. The reasons are in the [overview](1_overview.md) and the open choices in the [decisions](4_decisions.md). Facts about Orbit were read from its `agent-main` (`409269a`) on 2026-12-04. Landlock ABI facts are from the [kernel documentation for 7.2](https://docs.kernel.org/7.2/userspace-api/landlock.html).

## 1. What the crate owns

`cw-sandbox` owns starting a child inside a boundary: compiling a [boundary](1_overview.md#2-core-concepts) to one backend's form, checking the host can enforce it, and changing a `std::process::Command` so the child starts confined. It is mechanism (STD-02 §R4). It knows no tool's profiles, file names, provider directories or glob grammar.

It reads no environment and discovers no path (STD-02 §R3). `$HOME`, a temporary directory and every root are values the caller hands in. It does not run, wait for or supervise the child; that is `cw-supervise`'s.

## 2. The rules every backend follows

| Rule | How |
| --- | --- |
| Fail closed | A boundary the backend cannot hold, a backend the probe rejected, or a kernel below the ABI a right needs is an error before spawn. There is no weaker fallback, and no "best effort" mode (STD-05 §R5). |
| One answer per right | Each backend states what it enforces for reads, writes and network, and `Confined::enforcement()` returns it, so a caller can record what actually held. |
| Physical paths | Every root is canonicalized before it is compiled, and a root that does not exist is an error, not a silent no-op: a Landlock rule binds an inode, a bind mount needs a source, and SBPL matches the physical path (STD-05 §R6). |
| Trusted wrappers | `bwrap` and `sandbox-exec` come from a fixed list of absolute paths that the caller may extend only with a root-owned, not group- or world-writable file. `PATH` is never read. |
| Probe by applying | Availability means a trivial sandbox applied on this host, not a binary on disk. The result is cached per process and can be refreshed. |
| Writes imply nothing about reads | A read deny under a write root keeps the subtree unreadable and still writable, as in Orbit's plugin boundary. |
| Nested sandboxes | A boundary can only narrow what an enclosing sandbox already allows. The crate says so; it never claims to escape one. |

## 3. The backends

| | Landlock | Bubblewrap | Seatbelt |
| --- | --- | --- | --- |
| Platform | Linux 5.19+ (ABI 2) | Linux, unprivileged user namespaces | macOS |
| How it applies | ruleset built in the parent; `PR_SET_NO_NEW_PRIVS` and `landlock_restrict_self` in a `pre_exec` hook | argv prefix: `bwrap <mounts> -- program args` | argv prefix: `/usr/bin/sandbox-exec -p <profile> program args` |
| Process left between caller and child | none | `bwrap` and the pid-namespace init | none (`sandbox-exec` execs the program) |
| Reads | read roots only; denies carved by granting siblings | broad: `/` bound read-only, denies masked (`--tmpfs` or a `/dev/null` bind). Narrow: an empty root with only the read roots bound | broad: `allow file-read*`, denies as `deny file-read*`. Narrow: deny by default, read roots as `subpath` |
| Writes | write roots only (ABI 3, for `TRUNCATE`) | write roots bound writable over a read-only `/` | write roots only |
| Network | `Any`: no network ABI required; `None` or `Tcp`: ABI 10, handling TCP and UDP rights | `Any`; refuses `None` and `Tcp` | `Any` or `None` with a successfully applied profile; refuses `Tcp` |
| Extra | — | private `/dev`, `/proc`, `/tmp`; `--die-with-parent` | — |

The backends are not equivalent and the crate does not pretend they are. Reads are narrow by default: the child reads only its read and write roots, which must then include what the program loads (`/usr`, `/lib`, the dynamic loader, `/etc/ssl`). Orbit's build profile works this way. `broad_reads()` gives Orbit's agent posture instead: the host readable, less the named denies. Landlock has no broad mode with denies short of granting `/` and carving, which it does the same way. A port list compiles under Landlock at ABI 10 or later and is refused by the others. Combining Bubblewrap with Landlock inside it (Orbit does this for build `fetch`) is a later addition ([section 8](#8-out-of-scope)).

### 3.1 Landlock ABI floor

| Right | ABI | Kernel docs name |
| --- | --- | --- |
| reads, and moves across directories that would widen access | 2 | `REFER` |
| writes, truncate included | 3 | `TRUNCATE` |
| TCP bind and connect | 4 | `NET_BIND_TCP`, `NET_CONNECT_TCP` |
| device ioctls | 5 | `IOCTL_DEV` |
| abstract Unix sockets and signals outside the sandbox | 6 | scopes |
| connecting to a pathname Unix socket | 9 | `RESOLVE_UNIX` |
| UDP bind and send | 10 | `NET_BIND_UDP`, `NET_CONNECT_SEND_UDP` |

The recommended v1 floor is ABI 2, with each requested right refused below its own ABI. Unlike Orbit's TCP-only ruleset, the proposed restricted network modes require both ABI 4 TCP rights and ABI 10 UDP rights; a higher ABI alone is insufficient unless the implementation actually handles all four rights. ABI 5 and 6 protections may also be applied when available, but are not represented by the network report. The floor and alternatives remain open in [decision 4](4_decisions.md#4-what-landlock-abi-v1-requires).

### Network contract

The default `Network::None` denies IPv4 and IPv6 TCP bind and connect, and UDP bind, connect and send, including loopback. `Network::Tcp(ports)` permits TCP bind and connect only on the listed local or remote ports, respectively, and denies those UDP operations. An empty list permits no TCP bind/connect. Listed port 0 permits an explicit TCP bind to a kernel-assigned ephemeral port, whose actual number need not be listed; it does not mean all explicit ports. `Network::Any` adds no restriction on either protocol; enclosing sandboxes and host policy may still deny operations. Port rules do not filter IP addresses. No mode promises to control other protocols, Unix sockets, DNS via a proxy, or communication through another process.

The restricted modes assume the caller does not pass pre-existing network sockets to the child or let it acquire them from another process. Existing connections and previously bound sockets can bypass checks on new bind/connect, and a sandbox is not a substitute for controlling inherited descriptors or IPC. The caller must arrange those preconditions; the report covers only the stated operations on sockets created within the boundary, not all possible communication.

For Landlock, `None` handles both TCP and both UDP rights with no network allow rules. `Tcp` handles the same rights, grants both TCP rights for each listed port, and grants no UDP rights. Both require a working Landlock backend and ABI 10 or later; the ruleset must be built and applied without compatibility downgrades. At ABI 4–9, TCP alone is insufficient, so both modes are refused before spawn. `Any` does not request network rights and is subject only to the filesystem and other requested rights' ABI requirements.

Bubblewrap's isolated network namespace alone does not implement this contract: it can permit namespace-local loopback and bind operations, and does not revoke inherited sockets. It therefore refuses `None` and `Tcp` in v1; layering another mechanism is out of scope. Seatbelt may implement `None` only when its applied profile denies the specified TCP and UDP operations, including loopback; it refuses `Tcp` in v1. `Any` adds no network restriction on either backend. A failed probe, unsupported mode or missing required right makes `choose` reject that backend and `confine` return an error before spawn, never a partial network rule. A successful report describes this crate's applied restriction, not a promise that the host permits an `Any` operation.

## 4. API

```rust
/// What the child may reach. Every path is absolute; none is a glob.
pub struct Boundary { /* private */ }

impl Boundary {
    pub fn new() -> Self;                           // reads none, writes none, network none
    pub fn read(self, root: impl Into<PathBuf>) -> Self;
    pub fn broad_reads(self) -> Self;               // the whole host readable, less denies
    pub fn write(self, root: impl Into<PathBuf>) -> Self;  // implies read unless denied
    pub fn deny_read(self, path: impl Into<PathBuf>) -> Self;
    pub fn network(self, network: Network) -> Self;
}

/// IP TCP/UDP policy; see the network contract for operations and exclusions.
pub enum Network { None, Any, Tcp(Vec<u16>) }

pub enum Backend { Landlock, Bubblewrap, Seatbelt }

/// Base environment policy for the child before applying the explicit
/// `env` and `env_remove` mappings already set on `command` (`Command::get_envs`).
pub enum EnvPolicy {
    /// Start from an empty environment (`Command::env_clear`) and apply only
    /// the explicit mappings on `command` (such as those installed by
    /// `cw_supervise::env::allow` or `Allow::apply_from`).
    Cleared,
    /// Inherit the caller process's environment, modified by the explicit
    /// `env` and `env_remove` mappings on `command`.
    Inherit,
}

/// What this host can apply. Cached; `refresh` probes again.
pub struct Host { /* private */ }

impl Host {
    pub fn probe() -> &'static Host;
    pub fn refresh() -> Host;
    pub fn supports(&self, backend: Backend) -> Result<(), Unavailable>;
    pub fn landlock_abi(&self) -> Option<u32>;
    /// The backend this platform uses for a boundary, or why none fits.
    pub fn choose(&self, boundary: &Boundary) -> Result<Backend, Error>;
}

impl Boundary {
    /// Change `command` so its child starts inside this boundary under `env`.
    pub fn confine(
        &self,
        backend: Backend,
        command: Command,
        env: EnvPolicy,
    ) -> Result<Confined, Error>;
}

/// A command ready for `cw_supervise::Run::new`, plus anything that must
/// live until the child has started (the profile file, bind descriptors).
pub struct Confined { /* private */ }

impl Confined {
    pub fn command(&mut self) -> &mut Command;
    /// The command, and a guard to keep until `Run::run` has started it.
    pub fn into_command(self) -> (Command, Guard);
    pub fn enforcement(&self) -> Enforcement;
}

/// Who holds each part of the boundary.
pub struct Enforcement { pub reads: Hold, pub writes: Hold, pub network: NetworkEnforcement }
/// Effective requested mode and who enforces each protocol's stated operations.
pub struct NetworkEnforcement {
    pub mode: Network,
    pub tcp: Hold,
    pub udp: Hold,
}
/// `Kernel`: the backend enforces it. `Host`: left to the account's own rights.
pub enum Hold { Kernel, Host }
```

For `None` and `Tcp`, both protocol fields are `Kernel`; the mode supplies the permitted TCP ports, if any. For `Any`, both are `Host`: this crate adds no network restriction. A report is returned only for a successfully compiled boundary; it never labels an unsupported protocol as enforced. Other protocols, inherited sockets and IPC are outside these fields, and optional Landlock scopes are not reported here.

`confine` takes the program, arguments, working directory, explicit environment entries (`Command::get_envs`), and base `EnvPolicy` from the caller. Rust's stable `Command::get_envs` exposes explicit `env` and `env_remove` mappings, not whether `Command::env_clear` was called — so `Command` alone cannot distinguish an inherited environment from a cleared environment with the same mappings (including one built by `cw_supervise::env::Allow::apply_from`, which calls `env_clear` first). Passing `EnvPolicy` makes that base policy explicit without a boolean mode flag (STD-02 §R36).

- **Bubblewrap and Seatbelt** build a new `Command` for the wrapper, copy the program, arguments and working directory, call `env_clear()` when `env` is `EnvPolicy::Cleared` (leaving inheritance intact for `EnvPolicy::Inherit`), and replay each `Command::get_envs` entry via `Command::env` / `Command::env_remove` on the wrapper `Command` — never passing environment values in wrapper `argv` (STD-05 §R12).
- **Landlock** enforces `EnvPolicy::Cleared` by snapshotting `Command::get_envs`, calling `env_clear()`, and reapplying those entries before attaching `pre_exec`, so a cleared policy holds even if the caller did not call `env_clear` first. `EnvPolicy::Inherit` keeps the caller's `Command` in place and requires an uncleared `Command`.
- `cw_supervise::env::allow` and `Allow::apply_from` compose with `confine` when paired with `EnvPolicy::Cleared` (STD-05 §R10).

`Error` stands alone, as `cw_supervise::Error` does: `Unavailable { backend, reason }`, `Unenforceable { backend, what }` (for example a port list under Bubblewrap), `Path { path, source }` and `Spawn`. Adopters map it onto their own kind and code.

## 5. With cw-supervise

```rust
cw_supervise::env::allow(&mut command, &["PATH", "HOME"]);
let backend = Host::probe().choose(&boundary)?;
let confined = boundary.confine(backend, command, EnvPolicy::Cleared)?;
let (command, _held) = confined.into_command();
let outcome = cw_supervise::Run::new(command, Duration::from_secs(60)).run()?;
```

`cw-supervise` needs no change for Landlock or Seatbelt: the child is the program itself, in the group `cw-supervise` creates. Bubblewrap changes three things the caller must know:

- **The polite stop does not reach the program.** `SIGTERM` to the group reaches `bwrap`, which dies; `--die-with-parent` then kills the namespace init, and the kernel kills everything in the pid namespace. The program gets `SIGKILL`, not `SIGTERM` and the grace.
- **The sweep is stronger.** A descendant that calls `setsid` or daemonizes, which `cw-supervise` cannot sweep, is still inside the pid namespace and dies with it.
- **`--new-session`**, which Orbit passes to stop a child writing to the caller's terminal, puts the program in a session of its own, outside the group. The pid namespace still collects it. [Decision 3](4_decisions.md#3-bubblewrap-and-the-polite-stop) asks whether to keep it.

The Landlock hook is the only `unsafe` code the crate needs (`Command::pre_exec`), and it runs only async-signal-safe syscalls on a ruleset descriptor opened before `fork`. It is confined to one module, as `cw-supervise` confines its signal code.

## 6. Tests

- **Compilation, on any platform.** A boundary compiled to a Landlock rule list, a `bwrap` argv and an SBPL profile, checked against golden files, plus wrapper `Command` construction checks confirming that Bubblewrap and Seatbelt clear the wrapper environment only under `EnvPolicy::Cleared`, forward `Command::get_envs` mappings via `Command::env` / `Command::env_remove`, and never pass environment values in wrapper `argv` (STD-05 §R12). These need no kernel.
- **Enforcement, on the host that has it.** A child that tries to read a denied file, write outside a write root and connect to a live loopback listener, through the public API. A host without the backend reports a skip with the probe's reason, never a pass (STD-04 §R16).
- **Environment policy preservation, on the host that has each backend.** Using synthetic variable names and values inside an isolated child driver process so the shared test runner's environment is never mutated (STD-04 §R6) and no host ambient variable is relied on (STD-03 §R20), run a child (such as `/usr/bin/env`) through `Boundary::confine` and `cw_supervise::Run` across every available backend (Landlock, Bubblewrap, Seatbelt) to distinguish all three regimes:
  - *Cleared:* with a synthetic parent variable (`CW_SANDBOX_PARENT=parent_only`) present in the driver process and no explicit mappings on `Command`, `EnvPolicy::Cleared` yields an empty child environment (whether or not the caller called `Command::env_clear`).
  - *Inherited:* with the same synthetic parent variable present, `EnvPolicy::Inherit` delivers `CW_SANDBOX_PARENT=parent_only` to the child and honors `Command::env_remove` on a second synthetic parent variable (`CW_SANDBOX_DROP`).
  - *Explicitly configured:* with synthetic mappings (`Command::env("CW_SANDBOX_EXPLICIT", "synthetic_val")` and a `cw_supervise::env::Allow::apply_from` snapshot containing both allowed and disallowed synthetic keys), `EnvPolicy::Cleared` delivers only the explicitly configured or allowed synthetic variables and never `CW_SANDBOX_PARENT`, while `EnvPolicy::Inherit` delivers `CW_SANDBOX_PARENT` alongside the explicit overrides and without removed keys.
- **Network contract.** Through the public API, test TCP bind/connect and UDP bind/connect/send on IPv4 and IPv6, including loopback, for each supported mode; test listed and unlisted TCP ports, port 0 and its assigned ephemeral port, an empty port list, and the per-protocol report. Check `Any` adds no restriction in a controlled host environment. On Landlock, verify ABI 4–9 refuses `None` and `Tcp`, ABI 10 handles both protocols, and missing rights never downgrade silently. Check Bubblewrap refuses both restricted modes and Seatbelt refuses `Tcp`. State the inherited-socket and IPC exclusions in test documentation.
- **Capable CI lane (STD-04 §R8).** The required `cw-sandbox-enforcement-linux` job runs on a Linux runner provisioned with both backends' capabilities and sets `CW_SANDBOX_REQUIRE_ENFORCEMENT=1`. For Bubblewrap filesystem enforcement, provision `bwrap` and usable unprivileged user namespaces; explicitly run the denied-file-read and out-of-root-write cases with `Network::Any`, then verify Bubblewrap rejects `Network::None` and `Network::Tcp` before spawning a child. Bubblewrap's namespace is not the restricted-network backend.
- The required loopback cases explicitly select Landlock; they must not rely on `Host::choose` to select a backend or fall back to Bubblewrap. The runner must successfully apply a Landlock ruleset at ABI 10 or later with all four network rights (`NET_BIND_TCP`, `NET_CONNECT_TCP`, `NET_BIND_UDP`, and `NET_CONNECT_SEND_UDP`). Exercise the restricted modes against live loopback sockets, including denied TCP and UDP operations and the listed-port behavior of `Network::Tcp`.
- In `CW_SANDBOX_REQUIRE_ENFORCEMENT=1` mode, failure to probe or apply either required capability, a missing Landlock ABI/right, or any skipped enforcement case fails the job. Its status check is required for merge; the existing Linux/macOS OS matrix alone does not establish these capabilities.
- **Refusals.** A boundary the backend cannot hold, a missing root, a wrapper at an untrusted path, and a fake `bwrap` earlier on `PATH`.
- The required Linux enforcement lane is the capability guarantee for Bubblewrap filesystem enforcement and Landlock restricted-network enforcement. Other CI jobs may report a visible skip when their host lacks a backend, with the missing capability recorded as a handoff gap; they do not replace the required lane.

## 7. What stays with each tool

| Stays in Orbit | Why |
| --- | --- |
| `fsProfile` resolution, globs, last-match-wins rules, `denyRead` and `denyModify` | Orbit's policy language |
| The `.orbit` store exceptions, provider state directories, Codex side roots, Cargo cache grants | what Orbit's own children need |
| Anchor materialization for re-allows under a read-only parent, and the post-run guard | tied to Orbit's managed worktrees |
| The plugin-broker masks, the clock credentials file | Orbit's secrets |
| The bundled `bwrap` and its install by `orbit init` | Orbit's packaging; the crate only accepts its path |
| The list of credential paths to deny | [decision 2](4_decisions.md#2-ship-a-list-of-credential-paths-or-not) |

Orbit would build a `Boundary` from its resolved profile and keep the rest. Its Bubblewrap mount planner does more than a boundary can say (narrow re-allows nested inside a deny, in rule order); the crate's `write` roots plus `deny_read` cover the plugin backend and build profiles but not the agent profile without a further addition.

## 8. Out of scope

- Globs, rule order, or any policy grammar.
- Write denies nested inside a write root (Orbit's agent profile has them). Bubblewrap can express them with a read-only bind; Landlock cannot without the same carving reads use. Left until an adopter needs it.
- Landlock layered inside Bubblewrap (Orbit's build `fetch` phase).
- seccomp, cgroups and resource limits (memory, open files, CPU). `cw-supervise` bounds time and output; nothing in the kit bounds memory.
- Windows, FreeBSD, containers and VMs.
- Seatbelt port filters and per-port UDP rules.

## 9. Limits

- **Seatbelt is deprecated by Apple** and SBPL is undocumented. The kernel still enforces it, and Orbit and Codex both use it. A future macOS may remove it, and the crate would then report the backend unavailable.
- **Bubblewrap depends on host policy.** Ubuntu 24.04 and later restrict unprivileged user namespaces through AppArmor; the probe reports that and the operator fixes the host (Orbit's runbook RB-11 has the steps).
- **Broad reads are broad.** Under Bubblewrap and Seatbelt everything not denied is readable, including credentials the caller did not name.
- **The boundary is fixed at spawn.** A path created later under a write root is writable. A read deny that names a path absent at spawn holds under Seatbelt, which matches names, and under Landlock, which carves it as Orbit does. Bubblewrap cannot mask a path that does not exist, so it refuses such a boundary rather than skip the deny as Orbit's credential mask does.
