# cw-sandbox

Confine a child process. The crate compiles a confinement and attaches it to a
`std::process::Command`; the caller runs the command, with `cw-supervise` or its
own runner. It reads no environment variable and ships no list of system paths:
every root arrives as an argument.

This release holds the path rules, the descriptor hand-off and Linux Landlock.
Bubblewrap, Seatbelt and a call broker follow, by the plan in the
[design](../../docs/design/process-sandbox/1_overview.md).

```rust,no_run
# #[cfg(target_os = "linux")]
# fn confine(
#     root: std::path::PathBuf,
#     state: std::path::PathBuf,
#     runtime: &[cw_sandbox::landlock::PathGrant],
#     command: &mut std::process::Command,
# ) -> Result<cw_sandbox::landlock::Guard, cw_sandbox::Error> {
use cw_sandbox::landlock::{self, Boundary, Extra, Ruleset, Scope};

// 1. Check the rights against the kernel before anything is created.
let scope = Scope { confine_writes: true, deny_tcp: true }.require(landlock::abi())?;

// 2. Compile the grants. `runtime` is the caller's own list of what a child
//    needs to start; it is carved by the read denies like the roots.
let compiled = Boundary {
    read: vec![root.clone()],
    read_denies: vec![root.join("secrets")],
    write: vec![state],
    ..Boundary::default()
}
.grants(Extra { carved: runtime, uncarved: &[] })?;

// 3. Build the ruleset in the parent and attach it to the command.
let guard = Ruleset::new(&compiled.grants, scope)?.confine(command)?;
// Spawn the command, then drop the guard.
# Ok(guard)
# }
```

| Module | Target | Holds |
|---|---|---|
| `rule` | any | `Glob`, the path glob grammar; `List`, an ordered rule list where the last match wins; `expand` and `expand_each`, the existing paths rules match |
| `path` | Unix | `physical`, where a path that need not exist physically lies; `create_write_root`, which creates a directory there |
| `fd` | Unix | `Inherited` and `attach`, which hand a child descriptors at fixed numbers; `clear_of`, which moves a descriptor above them |
| `landlock` | Unix; the ruleset on Linux | `Scope` and `abi`, the rights and the kernel check; `Boundary`, `Extra` and `PathGrant`, the grants; `carve_out`; `Ruleset`, `Guard` and `tcp_connect_only` |

## Guarantees

- **Fail closed.** A right the kernel's Landlock ABI cannot hold, a path that cannot
  be resolved and a grant whose path is missing are errors before the child starts.
  There is no weaker mode and no best-effort flag.
- **The rights are checked first.** `Scope::require` refuses a scope the kernel
  cannot hold before `Boundary::grants` runs, because compiling grants can create a
  missing write root. A write-confining scope needs ABI 3 for the truncate right,
  even with no write root. Refusing TCP needs ABI 4. No ruleset is built below ABI 2,
  where a denied file could be moved into a readable directory.
- **One answer to where a path is.** `physical` resolves every existing component
  through its links and appends the names that do not exist yet. Grants are compiled
  and queried under that one resolution, so a check and the rule it leads to name the
  same place.
- **A write root is created where it resolved.** `create_write_root` creates each
  missing component owner-only, inspects each without following it, refuses a link or
  a non-directory in the way, and fails if the result resolves anywhere else. An
  existing directory is never modified.
- **A read restriction binds every grant.** Landlock has no deny, so a restricted
  path is withheld by not granting its ancestors. A read deny keeps no granted
  ancestor at all, so it cannot be listed either. A read exclusion keeps its directory
  listable. Both are carved out of the boundary's roots and of the caller's `carved`
  grants. A write root at or above a restriction stays writable there and is not
  readable there. A deny, an exact exclusion and the directory of a wildcard
  exclusion are each resolved to their physical path first, so a restriction written
  through a symbolic link holds. That directory is then walked as a path, so a
  wildcard character or a byte that is not UTF-8 in its resolved name is itself.
- **A name is matched as itself.** `/` is the only separator: a backslash is a
  character of a name. `?` is one character, however many bytes encode it. A name
  that is not UTF-8 is never taken for one that is, the name spelled with the
  replacement character U+FFFD included.
- **A named path must exist when the ruleset opens it.** Only a grant found by
  walking a directory may vanish before then; it is skipped and listed by
  `Ruleset::vanished`.
- **The ruleset stays out of the way of inherited descriptors.** `Ruleset::confine`
  moves the ruleset above every number the child remaps before either hook runs.
- **Every descendant is confined.** The child applies the ruleset between `fork` and
  `exec` with `no_new_privs` set, so everything it spawns inherits it.
- **Deterministic and quiet.** The same inputs on the same filesystem give the same
  grants. The crate does not log: what a caller may want to log is returned, as
  `Compiled::notices` and `Ruleset::vanished`.

## What it does not promise

- A read exclusion with a wildcard (`**/.env`) is held for the paths it matches when
  the grants are compiled. A name it matches that is created later is not withheld,
  and `Notice::ExclusionsHeldAtCompile` names the rule. An exact rule or a
  `<path>/**` rule holds for later names too.
- A rule cannot spell a name that is not UTF-8, so only a wildcard covers one:
  `*.env` withholds it and no exact rule does. In a match each byte that is not part
  of UTF-8 text counts as one character, which `*`, `?` and `**` match and nothing
  written in a rule does.
- Write rights cannot be taken back beneath a write root: a read deny inside one
  stops reads, not writes.
- A scope without `confine_writes` leaves writes to the kernel's default, and one
  without `deny_tcp` leaves the network alone. Landlock at these ABIs does not
  confine UDP, Unix sockets, signals or `ptrace`.
- An `uncarved` grant is added as given. It can reach a restricted path, so it is
  for paths the caller knows hold nothing restricted.
- `physical` asks the filesystem at the moment it is called. A caller that checks a
  path and compiles it later relies on `create_write_root` and on the ruleset opening
  each path again.
- `landlock::abi` reports a number and applies nothing, so a ruleset can still be
  refused when it is built.
- A relative path is not resolved against a working directory: the crate reads none.
  `Boundary::grants`, `Ruleset::new` and `create_write_root` refuse one. `physical`
  collapses it by name and leaves it relative.

## Errors

`Error::kind()` classifies every failure with `cw_base::Kind`: `Io` for a failed
filesystem or kernel call, `Refused` for a right the kernel cannot hold, a rule that
does not translate and a path that cannot be used as asked, and `Internal` for a
state the crate should not reach. `Display` is this crate's sentence; the
operating-system cause is on `source()`.

## Platforms

`rule` builds everywhere. `path`, `fd` and the grant half of `landlock` build on
Unix, so a caller can test what it would grant on macOS. `Ruleset`, `Guard` and
`tcp_connect_only` exist on Linux only; elsewhere `landlock::abi()` is negative and
`landlock::probe()` says why. The crate uses `libc` in `src/fd/` and in
`src/landlock/ruleset.rs`, for the calls a child makes between `fork` and `exec` and
for the three Landlock syscalls.

## Example

[`examples/read_only.rs`](examples/read_only.rs) prints a file from a child
that may read one directory and the system runtime.

## License

MIT.
