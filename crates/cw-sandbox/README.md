# cw-sandbox

Confine a child process. The crate compiles a confinement and attaches it to a
`std::process::Command`; the caller runs the command, with `cw-supervise` or its
own runner. It reads no environment variable and ships no list of system paths:
every root arrives as an argument.

It holds the path rules, the descriptor hand-off, Linux Landlock, Linux
Bubblewrap, macOS Seatbelt and the call broker, by the plan in the
[design](../../docs/design/process-sandbox/1_overview.md).

```rust,no_run
# #[cfg(target_os = "linux")]
# fn confine(
#     root: std::path::PathBuf,
#     state: std::path::PathBuf,
#     runtime: &[cw_sandbox::landlock::PathGrant],
#     command: &mut std::process::Command,
# ) -> Result<(), cw_sandbox::Error> {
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
//    The command holds the ruleset; spawn it when it is ready.
Ruleset::new(&compiled.grants, scope)?.confine(command)?;
# Ok(())
# }
```

| Module | Target | Holds |
|---|---|---|
| `rule` | any | `Glob`, the path glob grammar; `List`, an ordered rule list where the last match wins; `expand` and `expand_each`, the existing paths rules match |
| `path` | Unix | `physical`, where a path that need not exist physically lies; `create_write_root`, which creates a directory there |
| `fd` | Unix | `Inherited` and `attach`, which hand a child descriptors at fixed numbers; `Source`, a shared open object, for these and for a mount by descriptor |
| `landlock` | Unix; the ruleset on Linux | `Scope` and `abi`, the rights and the kernel check; `Boundary`, `Extra` and `PathGrant`, the grants; `carve_out`; `Ruleset` and `tcp_connect_only` |
| `seatbelt` | Unix to write a profile; macOS to run under one | `Profile`, the profile writer, with `Network` and `ReadBoundary`; `probe`, `probe_once` (asked once and remembered) and `Probe`, whether a child can be confined here; `WRAPPER`, the one trusted `sandbox-exec`; `escape`, `regex_escape`, `subpath`, `literal` and `deny_rule_reaches`, for a caller's own clauses |
| `bwrap` | Unix to write a plan; Linux to run under one | `Plan`, the option writer, with `Network`, `Rules`, `Unmountable`, `Unmounted`, `UnmountedDeny`, `Mask` and `Mounts`; `Wrapper` and `WRAPPER`, the trusted `bwrap`; `probe`, `probe_as`, `Probe` and `Shortfall`, whether a child can be confined here; `write_grants` and `prepare_write_grants`, with `WriteGrant`, `PathKind`, `Unsatisfied` and `Prepared`; `Authority` and `Evidence`, a mount by descriptor |
| `broker` | Unix; peers are authenticated on Linux and macOS | `RunSocket`, one run's private socket directory, with `Sweep` and `Kept`, what a sweep did; `Server`, `Handler`, `Request`, `Limits`, `Refusal` and `Closed`, the host's side; `Anchor`, the sandbox peers must be inside; `exchange`, `Timing`, `Response` and `ExchangeError`, the child's side |

## Seatbelt

On macOS a child is confined by a profile, text that `sandbox-exec` hands to the
kernel. The last clause that matches an operation decides it, so the order of the
clauses is the policy. `Profile` appends each clause where the profile now ends and
moves nothing, and a caller writes its own lines between them with `raw`.

The order decides only between clauses that name the operation alike. On macOS 27 a
clause that names one operation, such as `file-read-metadata`, wins over a general
one, such as `file-read*`, wherever each stands; before, the last one won. A line of
your own that must hold on both names each operation it is about:

- A read re-allow after a read deny, a mask or a read boundary names both:
  `(allow file-read* file-read-metadata (subpath "..."))`. With `file-read*` alone the
  content can be read on macOS 27 and `stat` still fails.
- A write re-allow after a read deny or a read boundary that must also remove or
  rename names both: `(allow file-write* file-write-unlink (subpath "..."))`.
- A file grant that a later clause of the crate is to take back is written in the
  general form, `file-read*` or `file-write*`.
- A network grant with a filter, such as `(allow network* (remote ip "localhost:80"))`,
  is not taken back by `Profile::network` on macOS 27. There a clause without a filter,
  as `(deny network*)` is, gives way to every clause with one.

```rust,no_run
# #[cfg(unix)]
# fn confine(
#     read: &[String],
#     modify: &[String],
#     scope: &cw_sandbox::rule::WriteScope<'_>,
#     scratch: &[std::path::PathBuf],
#     own_clauses: &str,
# ) -> Result<std::process::Command, Box<dyn std::error::Error>> {
# use cw_sandbox::seatbelt::{self, Network, Profile};
// A trial, not a file check: a process already inside a Seatbelt sandbox
// cannot apply another profile.
if !seatbelt::probe().available() {
    return Err("Seatbelt cannot confine a child here".into());
}
let mut profile = Profile::deny_default();
// 1. The write rules, in rule order. A rule listed in `scope` is refused
//    if a link would take it somewhere else.
profile.write_rules(modify, Some(scope))?;
// 2. A write deny on each writable directory above a denied path, so that
//    no directory holding one can be renamed aside and back.
let unlisted = profile.pin_denied_ancestors(read, modify, scratch)?;
// 3. The caller's own clauses, a re-allow for one program among them.
profile.raw(own_clauses);
// 4. The read denies, last: they outrank the general allows above them.
profile.read_denies(read)?;
profile.network(Network::Loopback);
// The wrapper, with the profile inline and an empty environment. Add the
// environment, the working directory and the streams, then spawn it.
let command = profile.confine("/usr/bin/env", ["true"])?;
# let _ = unlisted;
# Ok(command)
# }
```

A rule is an absolute path glob, and one with a leading `!` denies. A rule with no
wildcard, or with one trailing `/**`, becomes `(subpath ...)`; any other becomes a
regex over the whole path that ignores the case of ASCII letters. Either way a
trailing `/**` covers the path before it and everything beneath. Only the rule's own
`*` and `?` are wildcards: one in the name of a directory that a link in the rule
resolves to is a character. `mask_subpaths`, `mask_files` and `read_boundary` take
paths, not rules.

## Bubblewrap

On Linux a child is confined by a mount namespace that `bwrap` builds from an
ordered list of options. A later mount covers an earlier one, so the order of the
options is the policy. `Plan` appends each clause where the plan now ends, and a
caller writes its own options between them with `raw`.

```rust,no_run
# #[cfg(unix)]
# fn confine(
#     modify: &[String],
#     cache: &str,
#     hidden: &[std::path::PathBuf],
#     workspace: &std::path::Path,
# ) -> Result<std::process::Command, cw_sandbox::Error> {
use cw_sandbox::bwrap::{Mounts, Plan, Rules, Unmountable, Wrapper};

// 1. One walk of the filesystem for what the rules mount.
let rules = Rules::expand(modify, None)?;

// 2. The host read-only, with its own /tmp, /dev and /proc.
let mut plan = Plan::host_readonly(Wrapper::Host)?;
plan.git_metadata(workspace)?;
plan.restore_scratch(&rules)?;
// 3. The next clause counts this earlier writable bind when applying denies.
plan.raw(["--bind", cache, cache]);
// 4. The writable binds, then each deny and narrow re-allow in rule order.
//    What could not be mounted comes back.
let unmounted = plan.rules(&rules, Unmountable::Refuse)?;
# drop(unmounted);
// 5. What must stay hidden, last, so no earlier mount shows it again. A
//    path that is not there to hide comes back.
let absent = plan.hide(hidden, &Mounts::host()?)?;
# drop(absent);
plan.chdir(workspace)?;

// 6. `bwrap <options> -- <program>`, with an empty environment.
plan.confine("/bin/sh", ["-c", "make test"])
# }
```

A mount holds a path that exists, which the other two backends do not need. A deny
is a read-only mount over what is there when the plan is written. `Unmountable`
says what the rule clause does with a deny that no mount can hold, one whose path
is absent or one with a wildcard: `Refuse` refuses the plan where a writable mount
reaches it, for a caller that checks nothing afterwards, and `Defer` mounts what
exists, returns those denies in `Unmounted::denies` and leaves the check after the run
to the caller: `Rules::expansion` holds what each wildcard matched, to compare with.

`git_metadata` trusts what a checkout's `.git` says. Where `.git` is a file, the
directory it names, and the one that directory's `commondir` names, are shown
read-only when they lie under `/tmp`, so whoever can write those files chooses
which directory holding a `HEAD` is shown. Each pointer is read as a small
regular file without following a link; a caller that runs untrusted code in a
checkout keeps `.git` out of what it may write.

A positive rule beneath a deny re-allows one file or one subtree, and it too needs
its path on disk. `write_grants` lists those rules and `prepare_write_grants`
creates the missing paths inside a root the caller trusts.

Ask `probe` before building on a plan. A host can have `bwrap` and still refuse the
user namespace, and then there is nothing weaker to fall back to.

## The broker

A confined child sometimes needs something only its host may do. The host serves
such calls on a Unix socket, and the crate answers one question for it: is the
process on the other end inside the sandbox the host spawned? The answer comes from
the kernel, never from anything the child says.

For tests that call the broker from the test process itself, enable
`test-support` in `[dev-dependencies]` and use
`Anchor::for_ancestor(std::process::id())`. The same feature adds
`Server::wait_idle` to wait with a deadline until no connection holds an
admitted place. On Linux and macOS `Anchor::for_ancestor` admits the
named process and its descendants, subject to the usual user and process
identity checks. Ancestry is weaker than Linux pid namespace confinement.
The feature is off by default. Cargo can unify features across dependencies,
so check that `test-support` is absent from the production dependency graph.
Always use `Anchor::for_sandbox` in production. Its checks are unchanged.

```rust,no_run
# #[cfg(unix)]
# fn serve(
#     parent: &std::path::Path,
#     handler: std::sync::Arc<dyn cw_sandbox::broker::Handler>,
#     sandbox: &mut std::process::Command,
# ) -> Result<(), Box<dyn std::error::Error>> {
# use cw_sandbox::broker::{Anchor, Limits, RunSocket, Server};
// A private directory for this run, and the server on its socket. Until an
// anchor is set, nobody is served.
let server = Server::bind(RunSocket::create(parent)?, handler, Limits::default())?;

// Start the sandbox, and tell the child where the socket is. The path is
// not a credential.
let mut child = sandbox.env("BROKER_SOCKET", server.socket()).spawn()?;

// Name the sandbox. If it cannot be identified, admit nobody.
match Anchor::for_sandbox(child.id()) {
    Ok(anchor) => server.anchor(anchor),
    Err(_) => server.refuse_all(),
}
child.wait()?;

// Stops the listener and removes the socket and its directory.
server.shutdown()?;
# Ok(())
# }
```

Inside the sandbox the child calls `broker::exchange` and gets the handler's bytes back:

```rust,no_run
# #[cfg(unix)]
# fn call(
#     socket: &std::path::Path,
# ) -> Result<Option<Vec<u8>>, cw_sandbox::broker::ExchangeError> {
use cw_sandbox::broker::{Timing, exchange};
use std::time::{Duration, Instant};

// The five-minute deadline replaces the ten-second operation timeout.
// Allow five seconds to connect and at most 64 KiB of answer.
let timing = Timing::new(Duration::from_secs(10), 64 * 1024)
    .deadline(Instant::now() + Duration::from_secs(300))
    .connect(Duration::from_secs(5));

match exchange(socket, b"a request", timing) {
    Ok(response) => Ok(Some(response.body)),
    // Cut short or never begun: a `Server` has not handed it to its handler.
    Err(error) if !error.request_sent() => Ok(None),
    // The server may have acted on it, so it is not safe to just send it again.
    Err(error) => Err(error),
}
# }
```

`ExchangeError::timed_out` says whether one of those limits ended the exchange.

A frame is a four-byte big-endian length and a body. The crate reads no body and
writes none: what a request means, what an authenticated peer may ask for and what the
two answered refusals say are the handler's.

## Guarantees

- **Fail closed.** A right the kernel's Landlock ABI cannot hold, a path that cannot
  be resolved and a grant whose path is missing are errors before the child starts.
  There is no weaker mode and no best-effort flag.
- **The rights are checked first.** `Scope::require` refuses a scope the kernel
  cannot hold before `Boundary::grants` runs, because compiling grants can create a
  missing write root. The grants do not know the scope, so `Ruleset::new` refuses one
  thing later: a write grant under a scope that does not confine writes. A missing
  write root has been created by then. A write-confining scope needs ABI 3 for the
  truncate right, even with no write root. Refusing TCP needs ABI 4. No ruleset is built
  below ABI 2, where a denied file could be moved into a readable directory.
- **One answer to where a path is.** `physical` resolves every existing component
  through its links and appends the names that do not exist yet. Grants are compiled
  and queried under that one resolution, so a check and the rule it leads to name the
  same place. `carve_out` resolves what it is given the same way.
- **A write root is created where it resolved.** `create_write_root` creates each
  missing component owner-only, inspects each without following it, refuses a link or
  a non-directory in the way, and fails if the result resolves anywhere else. An
  existing directory is never modified. `Compiled::resolved_write_roots` gives the
  physical path used for each `Boundary::write` entry, in order, including repeats.
  Entries in `Boundary::write_files` do not add to this list.
- **A read restriction binds every grant.** Landlock has no deny, so a restricted
  path is withheld by not granting its ancestors. A read deny keeps no granted
  ancestor at all, so it cannot be listed either. A read exclusion keeps its directory
  listable. Both are carved out of the boundary's roots and of the caller's `carved`
  grants. A write root at or above a restriction stays writable there and is not
  readable there. A deny, an exact exclusion and the directory of a wildcard
  exclusion are each resolved to their physical path first, so a restriction written
  through a symbolic link holds. That directory is then walked as a path, so a
  wildcard character or a byte that is not UTF-8 in its resolved name is itself.
- **A name is matched as itself.** Rules separate with `/`. On Unix a backslash
  is a character of a name; on Windows `Glob::matches` reads each backslash in a
  path as `/`. `?` is one character, however many bytes encode it. A name that is
  not UTF-8 is never taken for one that is, the name spelled with the replacement
  character U+FFFD included.
- **A named path must exist when the ruleset opens it.** Only a grant found by
  walking a directory may vanish before then; it is skipped and listed by
  `Ruleset::vanished`. A carved grant is resolved when the grants are
  compiled, so a named one that is absent is refused there.
- **The ruleset stays out of the way of inherited descriptors.** `Ruleset::confine`
  moves the ruleset above every number the child remaps before either hook runs.
- **A child gets the object it was handed.** `Inherited` shares ownership of the open
  object and the command holds it, so nothing the caller closes or opens before the
  spawn changes what the child finds at the number.
- **Every descendant is confined.** The child applies the ruleset between `fork` and
  `exec` with `no_new_privs` set, so everything it spawns inherits it.
- **Deterministic and quiet.** The same inputs on the same filesystem give the same
  grants. The crate does not log: what a caller may want to log is returned, as
  `Compiled::notices`, `Ruleset::vanished`, the broker's `Sweep` and the
  directories `Profile::pin_denied_ancestors` could not list, or handed to
  `Handler::closed`, `Handler::watcher_failed` or `Handler::accept_failed`.

Seatbelt's:

- **`sandbox-exec` comes from one place.** `/usr/bin/sandbox-exec`, looked up again
  when the command is built and not only at the probe. `PATH` is never read. Its
  options end at `--`, so a program whose name starts with `-` is a program.
- **Every path the crate writes is physical and escaped.** A rule's literal part and
  every path argument is resolved through its links first, because the kernel
  compares physical paths: a deny written through a link holds. A `"` and a `\` are
  escaped, and no other character ends a string, a newline included.
- **A path that cannot be written exactly is refused.** A relative rule or path and a
  physical path that is not UTF-8 are errors. Nothing is appended by a call that
  fails.
- **The order is the caller's.** Each call appends where the profile ends. A read
  deny outranks the general allows before it, a caller's re-allow included.
- **A scoped write rule keeps its place.** A rule listed in a `WriteScope` is granted
  only if its literal part is its own physical path and lies under the scope's root.
  A link in the way, a dangling one included, a different spelling and a `..` are
  refused with `Error::Scope`.
- **What holds a denied path cannot be moved.** Each writable directory above a path
  that a read or a write rule denies gets a write deny on itself alone. For a glob
  deny the matches that exist are found, and the directories above each are pinned.
  Directories that could not be listed are returned, not skipped in silence.
  `mask_subpaths`, `mask_files` and `read_boundary` hold every existing directory
  above their paths the same way.
- **A read-denied path stays where its deny is.** Seatbelt matches names, so each read
  deny is written with a second deny on renaming or removing the same paths. A
  confined process cannot rename a read-denied entry, move a file out of a
  read-denied directory, or swap the directory with another, and so cannot read any
  of it under a new name. `read_boundary` keeps narrower denies inside readable trees.
  It holds each tree it denies the same way,
  except the readable trees it re-allows inside, which stay free to change.
- **No profile, no run.** `probe` tries a profile before a caller builds on one, and
  asks the kernel first whether this process is already sandboxed. If a profile
  cannot be applied, `sandbox-exec` exits without running the program. There is no
  unconfined fallback.
- **The child's environment is empty until the caller fills it.** `sandbox-exec`
  would pass its own on.

Bubblewrap's:

- **A trusted wrapper.** `/usr/bin/bwrap` is run by its path and `PATH` is never
  read. A candidate the caller adds must be owned by root and not writable by group
  or others, as must every directory above it, with no link on the way, and it is
  checked again when the command is built.
- **A read-only host with a private `/tmp`, `/dev` and `/proc`.** Every namespace
  but the network's is new, and the child dies with its parent.
- **A deny inside an allow holds.** The rule clause mounts each deny read-only after
  the writable bind above it and each narrow re-allow after its deny, in rule
  order. A re-allow that a later deny covers is not mounted.
- **What holds a deny is a mount point.** Each writable directory above a mounted
  deny is bound onto itself, so it cannot be renamed aside with the deny in it.
  `restore_scratch` does the same for the directories Bubblewrap would otherwise
  create writable on the private `/tmp`.
- **A deny no mount can hold is refused, or handed over.** `Unmountable::Refuse`
  refuses a plan whose deny names an absent path or a wildcard under a writable
  mount, or matches a dangling link. A path beneath a regular file is an absent one if
  the rule spells the file's own path; through a link or a `..` it cannot be inspected,
  which refuses the plan too. A path also counts as under a writable mount if a name on
  its way is looked up in a writable directory, a link there for instance, wherever that
  link leads: the child can replace the name. `Unmountable::Defer` mounts what exists and
  returns exactly those denies, each with the reason it would have been refused for.
- **A hidden path is hidden, or the plan is refused.** `mask` and `hide` refuse when
  the child would still reach the path, or what a mount beneath it shows, through a
  bind of the plan or another mount of the same filesystem, and `hide` when the
  plan grants a path inside it. The other mounts are those of the table the caller
  passes: `Mounts::host` reads this process's, which the child's view of the host
  comes from, and any other table, as a test
  parses, leaves that part unchecked.
- **A descriptor mounts the object that was opened.** `bind_by_descriptor`, `pin`
  and `hold_at` put an open object in place of a path, so replacing the path
  afterwards changes nothing, and `Plan::evidence` names the object mounted.
- **A failed probe is a refusal.** Anything but a child that ran is `Failed` or
  `Unselected`. `probe_as` drops every group and the user before the wrapper runs.
- **A plan written for reading cannot be launched**, and no plan can off Linux.
- **The child's environment is what the caller adds.** The command starts with
  none. Bubblewrap sets one variable itself: `PWD`, the directory it starts the
  program in.

The broker makes these guarantees with `Anchor::for_sandbox`.

- **Only a peer inside the anchored sandbox reaches the handler.** The peer must run
  as the server's own user. On Linux its pid namespace must be the one whose leader
  was found beneath the sandbox process, and that leader must still be the same
  process, so a recycled namespace does not pass. On macOS its parent chain must
  reach the `sandbox-exec` process the caller spawned, with start times in order; an
  orphaned peer is refused.
- **A peer that cannot be placed is closed.** A failed query, a missing kernel
  facility and an anchor that was never set all end the same way: the connection is
  closed with no reply, so nothing shows whether the socket belongs to a live run.
- **What the handler hears of a close.** `Handler::closed` is told of each connection
  closed without an answer, except a cancellation watcher that could not start, which
  goes to `Handler::watcher_failed`, and three closes that no method is told of: a
  connection whose blocking mode or read or write timeout could not be set, one the
  queue could not take, and one still queued when the server stops. On macOS a peer
  that has already closed when the server accepts it can be one of the first kind,
  while one that closes before a worker reads its request is reported as
  `Closed::IncompleteRequest`.
- **The peer is checked twice.** Once when it connects and again after its request
  was read, just before the handler runs. A peer that exited or was replaced in
  between is closed without an answer, even if another process kept its connection.
  Where the kernel offers a descriptor for the peer (Linux 6.5), a recycled pid
  cannot stand in; elsewhere the start time is compared.
- **Nothing is dispatched before the frame is complete.** The declared length is
  compared with the cap before any body is read or allocated. A request that is not
  whole by its deadline is closed, however steadily it arrives. One connection
  carries one exchange.
- **Waiting is bounded.** Every socket read and write has a timeout.
  A zero `Limits::operation` is refused before binding. If a worker cannot start
  its cancellation watcher pipe or thread, it closes the connection without
  calling `Handler::call` and reports the `io::Error` to
  `Handler::watcher_failed`.
  The request deadline starts when a worker takes the connection.
  At most `Limits::in_flight` calls run (from 1 through `Limits::MAX_IN_FLIGHT`) and
  `Limits::queued` wait (at most `Limits::MAX_QUEUED`). The admission channel and
  the worker list are allocated for that capacity before the socket is bound, and
  anything larger is `Error::Limits`. The next authenticated peer is answered
  with the handler's bytes for `Refusal::Busy` without its request being read.
- **A failed accept does not stop the server.** A process with no descriptor left
  cannot take a connection. `Handler::accept_failed` is told once for each run of failures,
  and the server tries again with a short pause between tries. Linux keeps the
  connection waiting until then; macOS closes it.
- **A handler that panics costs one connection.** A panic that unwinds out of
  `Handler::call`, `Handler::refusal`, `Handler::closed` or
  `Handler::watcher_failed` stays on the connection
  it happened on, on a worker and on the accept thread alike. That peer sees a
  close, its request is not retried, and the worker and its place go on to the
  next connection. A panic in `call` or `refusal` is reported once, as
  `Closed::HandlerPanicked`; a panic in `closed`, `watcher_failed` or
  `accept_failed` is dropped with what it was reporting.
- **The socket is private to the user.** `RunSocket::create` checks the directory
  a run directory is created under with `cw_fs::dir::private_root`: that directory
  itself must be owned by the effective user, not a link, and carry no group or
  other permission bits — `0700` when created here, but an existing directory
  needs only to carry none of those bits, not to be exactly `0700`. Each ancestor
  above it must be owned by this user or root and, if group or others can write
  to it, carry the sticky bit, as on `/tmp`; an ancestor that is a link is
  accepted only when root owns the link, and its target is checked the same way.
  A missing parent or ancestor is created at `0700` along the way. In a shared
  sticky ancestor other users can still create entries and manage the entries
  they own; the sticky bit stops them removing or renaming an entry they do not
  own, so they cannot replace this user's entry for a directory on the way to
  the socket. That directory's missing group and other permission bits are
  what keep other users out of it. The run directory itself
  is created at `0700`, and the socket path is refused before anything is
  created if it does not fit a socket address. It is never moved to a temporary
  directory.
- **A run removes what it created, and only that.** Dropping a `Server` or a
  `RunSocket` removes the owner file, the socket once the server has bound it, and
  the directory, on every failure path too. A name it did not create is never
  unlinked: a file found where the socket would go, or anything else in the
  directory, stays, and the directory with it. `Server::shutdown` and
  `RunSocket::remove` report that; a drop cannot.
- **A sweep removes only what it is sure of.** A server that was killed is swept
  by the next `RunSocket::create` under the same parent, and by
  `RunSocket::sweep_orphaned`. A run directory goes only when its owner record is
  a regular file of this user holding exactly a pid and a start time, the kernel
  has no process with that pid or the process with that pid started at another
  time, and the directory holds nothing but this user's socket and owner file. An
  owner that could not be looked up, an inexact record and a directory holding
  anything else are left untouched and listed in `Sweep::kept` with the reason.
- **The client knows who answered.** `exchange` checks that the process serving the
  socket runs as its own user before it sends, and reads no more than its response
  cap. With a deadline, the whole exchange ends at it. With a connect limit, a connect
  to a server whose queue stays full ends at that. A `Timing` starts with neither, and
  then such a connect waits on Linux for as long as the queue is full. macOS refuses it
  at once.
- **The client knows what was sent.** `Response::request_sent` and
  `ExchangeError::request_sent` are true only when the whole request was written. When
  it was not, a `Server` has not handed it to its handler. When it was, the outcome of a
  failed exchange is unknown.

## What it does not promise

- A read exclusion with a wildcard (`**/.env`) is held for the paths it matches when
  the grants are compiled. A name it matches that is created later is not withheld,
  and `Notice::ExclusionsHeldAtCompile` names the rule. An exact rule or a
  `<path>/**` rule holds for later names too. A wildcard rule about a directory that
  does not exist, or that would lie beneath a regular file, matches nothing.
- A rule cannot spell a name that is not UTF-8, so only a wildcard covers one:
  `*.env` withholds it and no exact rule does. In a match each byte that is not part
  of UTF-8 text counts as one character, which `*`, `?` and `**` match and nothing
  written in a rule does.
- Write rights cannot be taken back beneath a write root: a read deny inside one
  stops reads, not writes.
- A scope without `confine_writes` leaves writes to the kernel's default, so it takes
  no write grant, and one without `deny_tcp` leaves the network alone. `Scope` has no
  default: a caller states both. Landlock at these ABIs does not
  confine UDP, Unix sockets, signals or `ptrace`.
- An `uncarved` grant is added as given. It can reach a restricted path, so it is
  for paths the caller knows hold nothing restricted.
- `physical` asks the filesystem at the moment it is called. A caller that checks a
  path and compiles it later relies on `create_write_root` and on the ruleset opening
  each path again.
- `landlock::abi` reports a number and applies nothing, so a ruleset can still be
  refused when it is built.
- A descriptor handed to a child stays open in the parent until the command, and the
  plan or ruleset it was given to, are dropped. A parent that reads a pipe to its end
  drops them first when the child holds the other end. A Landlock ruleset stays open
  the same way, close-on-exec, until its command is dropped.
- A relative path is not resolved against a working directory: the crate reads none.
  `rule::expand` and `rule::expand_each` refuse one with `Error::NoAncestor`, and
  `bwrap::Rules::expand`, `bwrap::write_grants`, `bwrap::prepare_write_grants`,
  `Boundary::grants`, `Ruleset::new` and `create_write_root` refuse one with
  `Error::Relative` (for the three Bubblewrap entry points, for every rule form,
  positive or `!`-marked, before reading the filesystem). `physical` collapses it by
  name and leaves it relative.

- `Profile::raw` is not read. A caller's line can allow anything, and a line placed
  after a deny outranks it. On macOS 27 a line that names a single operation, such as
  `file-read-data` or `file-write-data`, also outranks a deny of the crate that comes
  after it, a mask included. The exceptions are the operations the crate denies by
  name: `file-read-metadata`, and `file-write-unlink` by a read deny or a read
  boundary. A network grant with a filter outranks `Network::None` and
  `Network::Loopback` in the same way.
- What a read deny, the read boundary or a mask denies cannot be read or listed, and
  its size, owner and times stay closed. Whether a path is there, and whether it is a
  file or a directory, is not kept secret.
- A read deny costs the denied entry its removal: Seatbelt has one operation for
  removing a name and renaming it, so a confined process can write a read-denied
  file but cannot delete it, or replace it by renaming another file onto it.
- A pin is for a path that exists when the profile is written. A glob deny still
  denies a name created later, but the directories above that name are not pinned.
  A match inside a directory that could not be listed has no pin either.
- A rule cannot spell a `*` or a `?` that is part of a name. `mask_subpaths` and
  `mask_files` take such a path as it is.
- A profile is checked when it is applied, not when it is written. A clause the
  kernel refuses ends `sandbox-exec` before the program runs.
- `Network::Loopback` allows every local port and every Unix socket the profile has
  not masked. There are no per-port rules. To add nothing about the network, do not
  call `Profile::network`.
- `sandbox-exec` finds a program with no `/` in its name on its own default path.
  Pass an absolute path.
- `deny_rule_reaches` answers for the whole directory above a glob's first wildcard:
  it can say yes where the clause does not reach.

- `Plan::raw` accepts trusted options verbatim. The plan recognizes literal
  `--bind` and `--ro-bind` triples. Use physical paths. The rule clause accounts
  for earlier writable `--bind PATH PATH` mounts. Other forms and later mounts
  remain the caller's responsibility.
- An alias resolves its source and repeats existing binds in order. It starts
  read-only unless a covering bind grants writes. A candidate wrapper is
  checked again at command construction, but its path can change before spawn.
- Bubblewrap over the host restricts writes, not reads. The child reads what the
  user can, except what `mask` or `hide` covers. `Plan::empty_root` shows only
  what the caller binds.
- `/usr/bin/bwrap` gets no ownership check. The network is the host's unless the
  plan starts from `empty_root` with `Network::None`. There is no system call filter
  and no capability drop beyond Bubblewrap's own.
- A deny holds what exists when the plan is written. A name created later under a
  wildcard deny has no mount: `Refuse` refuses such a plan where a writable mount
  reaches it, and `Defer` leaves the check to the caller.
- A deny whose path exists is mounted where the path leads. What is there stays
  read-only. The name does not: if it runs through a link in a writable directory, the
  child can point that link elsewhere. Write such a rule with the resolved path, or deny
  the directory that holds the link.
- A wildcard does not go through a link. `!/data/*/cache` matches no `cache` behind a
  link in `/data`; a deny for one is written with the path of the directory that holds
  it.
- `restore_scratch` binds the host's directory read-only, so the child reads what
  else that directory holds.
- A file under `hide` cannot be opened at all, where one under `mask` reads empty.
- A path that does not exist cannot be hidden, and one created there later is open to
  the child. `hide` returns the paths it skipped for that. `mask` skips a missing file
  without saying so, and refuses a missing directory.
- A stop signal sent to the child's process group reaches `bwrap`, which then kills
  everything in the namespace: the program gets no polite stop.

- The broker separates a confined child from its host. It is not a boundary between
  two unconfined processes of one user, which can do what the handler does without
  asking. It authorizes nothing: it says where a peer is, and the handler decides
  what that peer may ask for. Every process in the anchored sandbox is the same peer.
- The socket's path is not a secret, and there is no token. The random part of a
  run directory's name only avoids collisions.
- The server puts no time limit on `Handler::call` and no cap on what it returns.
  It sets `Request::cancelled` when the peer closes or sends more input and when
  the server shuts down; stopping is the handler's part, and `Server::shutdown`
  waits for it.
- `cw-supervise`'s `Run` gives no pid, and `Anchor::for_sandbox` needs one, so a
  run with a broker needs its own runner.
- On Linux the anchor is a pid namespace, so the broker pairs with a sandbox that
  has one. A child confined by Landlock alone shares the host's pid namespace and
  cannot be anchored. Finding the namespace needs `/proc` and a kernel built with
  `CONFIG_PROC_CHILDREN`, and the two failures differ in timing: without `/proc`
  the first `/proc/self/ns/pid` query fails at once, before any search starts, so
  `Anchor::for_sandbox` fails immediately; a search that starts but finds no
  leader beneath the sandbox — for example on a kernel without
  `CONFIG_PROC_CHILDREN`, where no descendant is visible — polls for five seconds
  and then fails.
- The socket file's own mode follows the process's umask. Its directory is what
  keeps other users out.
- A run directory whose owner could not be recorded, because the process's start
  time was unreadable, is never swept: only dropping its `RunSocket` removes it.
  Nor is one a sweep was not sure of: it stays, and is reported again, until the
  caller looks at it.
- A sweep asks this process's own kernel view whether a pid is gone. A broker
  directory shared between pid namespaces must not be swept from a namespace that
  cannot see the owners.
- The recovery from a panic is for a panic that unwinds. A process built to abort
  on panic ends. What the handler's own state is after its panic, a poisoned lock
  for one, is the handler's to recover: the server only keeps serving.
- `Server::refuse_all` does not reach back. A connection admitted under an anchor
  set earlier is still checked against that anchor and served; shutting the server
  down is what stops those.
- With the minimum Rust toolchain on Linux, a client write to a peer that has closed
  raises `SIGPIPE`. A host keeps the signal ignored, as Rust programs do by
  default.
- A peer that closes its connection before a worker reads its request, and is still
  running, is closed unserved on macOS. On Linux its request is dispatched, to a
  call that is cancelled.
- An `exchange` error names the step that failed. It does not say whether the server
  dispatched the request.

### Left out on purpose

- **No system call filter.** No backend installs a seccomp filter. An allowlist
  does not fit a sandbox for developer tools: shells, compilers, language
  runtimes and their C libraries make different calls, and a list narrow enough
  to protect would refuse ordinary work as each of them changes. The crate
  confines what files a child reaches and, where asked, TCP. It does not narrow
  what the child may ask of the kernel.
- **What that leaves open on Linux.** Under Landlock, `deny_tcp` and
  `tcp_connect_only` cover TCP only: UDP and other kinds of socket are not
  restricted. Under Bubblewrap the plan does not stop the child from creating
  user namespaces of its own, so where the host allows them the child reaches
  the kernel code they open up.
- **No Landlock ABI 5 or 6 rights.** The crate does not restrict `ioctl` on
  device files (ABI 5), and does not scope abstract Unix sockets or signals to
  the sandbox (ABI 6), on any kernel.
- **Seatbelt reads that stay allowed.** `Profile::deny_default` allows
  `sysctl-read`, so the child can read system settings and facts about the
  machine, and `file-read-metadata`, so it can learn whether a path exists and
  its size, owner and times without reading its content. The masks, the read denies
  and the read boundary name `file-read-metadata` as well, which closes the size, owner
  and times of what they deny, but not whether a path is there or whether it is a file
  or a directory.

## Errors

`Error::kind()` classifies every failure with `cw_base::Kind`: `Io` for a failed
filesystem or kernel call, `Refused` for a right the kernel cannot hold, a rule that
does not translate, a path that cannot be used as asked and broker limits that
cannot serve, and `Internal` for a state the crate should not reach. `Display` is
this crate's sentence; the operating-system cause is on `source()`.

## Platforms

`rule` builds everywhere. `path`, `fd` and the grant half of `landlock` build on
Unix, so a caller can test what it would grant on macOS. `Ruleset` and
`tcp_connect_only` exist on Linux only; elsewhere `landlock::abi()` is negative and
`landlock::probe()` says why. `seatbelt` builds on Unix, so a profile's text can be
compared with a stored copy on any of them; off macOS `seatbelt::probe()` is
`NotMacos` and `Profile::confine` finds no wrapper. `bwrap` builds on Unix for the
same reason; off Linux `bwrap::probe()` is `NotLinux` and `Plan::confine` and
`Plan::pin` are errors. `broker` builds on Unix. It answers on Linux and macOS: on
another Unix no process can be identified, so `Anchor::for_sandbox` is an error and
every peer is closed.

The crate uses `libc` in `src/fd/` and in `src/landlock/ruleset.rs`, for the calls a
child makes between `fork` and `exec` and for the three Landlock syscalls, and in
`src/process/` and `src/broker/`, to read a process's identity, a socket peer's
credentials and a connect's deadline, and in `src/seatbelt/probe/macos.rs`, to ask
the kernel whether this process is already sandboxed, and in
`src/bwrap/descriptor.rs` and `src/bwrap/probe/linux.rs`, to open and inspect a mount
source, keep it open across `exec`, and drop to another user for a trial.

## Examples

[`examples/read_only.rs`](examples/read_only.rs) prints a file from a child
that may read one directory and the system runtime.

[`examples/seatbelt.rs`](examples/seatbelt.rs) writes a profile for one workspace
and, on macOS, runs a shell under it: the workspace is writable, one directory in it
is unreadable, and neither it nor what holds it can be moved.

[`examples/bwrap.rs`](examples/bwrap.rs) writes a plan for one workspace and, on
Linux, runs a shell under it: the host is read-only, the workspace is writable, and
one directory in it can be neither written nor moved.

[`examples/broker.rs`](examples/broker.rs) serves one call to a child it starts
inside a sandbox: `sandbox-exec` on macOS, a pid namespace on Linux.

In a project of your own, add what the four use and copy the files to `examples/`:

```sh
cargo add cw-sandbox cw-supervise
```

## Moving from 0.2

Code that compiles with 0.2 compiles with 0.3. Three things can behave differently at run time:

- **Relative rules are refused.** `rule::expand` and `rule::expand_each` return
  `Error::NoAncestor`; `bwrap::Rules::expand`, `bwrap::write_grants` and
  `bwrap::prepare_write_grants` return `Error::Relative`. Join a rule to an absolute directory
  before passing it, and keep a leading `!` in front of the joined path.
- **`/**` is the whole filesystem** in `bwrap::Rules`. It used to grant nothing there. Check a
  rule list that can contain it.
- **A readable directory no longer opens a denied one inside it** in
  `seatbelt::Profile::read_boundary`. Name the inner directory as readable to open it.

`Limits::operation` must not be zero. `Handler::watcher_failed` is new and has a default, so a
handler need not change.

## Moving from 0.1

The broker's types changed after 0.1 in ways that need an edit before a caller compiles.
Whom the broker serves and refuses did not change.

- `exchange` returns a `Response`. The bytes it used to return are `response.body`.
- `Timing` is built with `Timing::new(operation, response_cap)` and, if wanted,
  `.deadline(instant)` and `.connect(duration)`. It can no longer be written as a struct
  literal. Its fields can still be read and set.
- `Limits` can no longer be written as a struct literal either. Start from
  `Limits::default()` and set the fields that differ.
- `ExchangeError::ResponseTooLarge` has a second field, `request_sent`. A pattern that
  named only `declared` needs `..`.
- `Handler::accept_failed` is new and has a default, so a handler need not change.

A plan can be refused that 0.1 accepted: `bwrap::Plan::rules` now also refuses, or lists, a deny
for an absent path or with a wildcard when a name on the path's way is looked up in a writable
directory, wherever that name leads. Write such a rule with the resolved path.

## License

MIT.
