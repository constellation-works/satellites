# cw-supervise

Run a child process within bounds: in its own process group, with a required deadline,
a polite stop at the deadline, on request or when the watcher sees a held signal, a final
group-sweep attempt and bounded leader reap for a spawned child, and capped output.
Runs synchronously on standard-library threads. The crate uses `libc` for POSIX signal
actions and masks in `src/signal/` and for macOS group membership in `src/run/group/darwin.rs`.

```rust
use cw_supervise::{Cap, End, Run, env};
use std::process::Command;
use std::time::Duration;

let mut command = Command::new("git");
command.args(["status", "--porcelain"]);
env::allow(&mut command, &["PATH", "HOME", "LANG"]);

let outcome = Run::new(command, Duration::from_secs(30)) // the deadline is required
    .stdin(Vec::new())                                   // default: none, the child reads EOF
    .stdout(Cap::truncate(1 << 20))                      // or Cap::kill(n)
    .stderr(Cap::truncate(64 << 10))
    .grace(Duration::from_secs(1))                       // default 1 s
    .run()?;                                             // Err: Spawn { program, source } | Unsupported
```

`Run::new(..).combined(Cap::kill(n))` captures both streams as one interleaved log instead.

| Type | Holds |
|---|---|
| `Outcome` | `end`, the `stdout` and `stderr` captures, and `swept` (verified group cleanup and leader reap, or a held signal prevented spawn) |
| `End` | `Exited(ExitStatus)`, `TimedOut`, `OutputLimit` or `Interrupted(StopSignal)` |
| `StopSignal` | `Interrupt` (`SIGINT`), `Terminate` (`SIGTERM`) or `Hangup` (`SIGHUP`) |
| `Captured` | `bytes`, `truncated` (more than the cap was written), `complete` (reading ended at end of file or at a kill cap) |
| `Finish` | What a stoppable run returns: `Ended(Outcome)` or `Stopped(Stopped)` |
| `Stopped` | `started` (whether there was a child), both captures and `swept`; no exit status |
| `Cap` | `truncate(n)`: keep `n` bytes, drain the rest; `kill(n)`: keep `n` bytes and request a final group sweep; check `Outcome::swept` to verify cleanup |

## Stopping one run

```rust
let (run, handle) = Run::new(command, Duration::from_secs(600)).stoppable();
std::thread::spawn(move || {
    // when something decides that the run should stop
    let in_time = handle.stop();
});
match run.run()? {
    Finish::Ended(outcome) => { /* as from Run::run */ }
    Finish::Stopped(stopped) => { /* stopped.started, .stdout, .stderr, .swept */ }
}
```

- The group gets what it gets at the deadline: `SIGTERM` and `SIGCONT`, the grace, the final
  sweep. The run returns after that. Other runs and the process carry on.
- While the child runs, the run looks for a stop at least every 20 ms. `SIGTERM` follows within
  that, plus the time the system takes to schedule the thread that waits in the run.
- `stop()` takes no lock and returns at once. `true` says that the request came in time. The run
  then returns `Stopped`, also when the child exits by itself before the signal reaches it; its
  status is not reported. `false` says that the run had already ended or failed, or was dropped.
- Two things go before a request in time: a real stop signal to the process, which makes the run
  `Ended` with `End::Interrupted`, and an `Error`.
- A stop before the start is in time: no child is started, and `Stopped::started` is `false`.
- A second `stop()`, and one through a clone, answers as the first did. Dropping a handle stops
  nothing. A handle belongs to the one run it was made with.

## Guarantees

- **The crate isolates the child.** It sets the new process group and all three stdio handles
  on the caller's command, so a caller cannot forget them. Program, arguments, environment,
  working directory and inherited descriptors stay the caller's; nothing is closed.
- **When the watcher sees a deadline, an accepted stop or a held stop signal**, it attempts
  `SIGTERM` followed by `SIGCONT`, waits up to the grace (ending early once the leader exits), then attempts
  a `SIGKILL` sweep followed by a bounded leader wait and, unless `ECHILD`
  already showed the leader was reaped elsewhere, a nonblocking reap.
- **The supervisor holds default stop signals.** During a run, `SIGINT`, `SIGTERM`
  and `SIGHUP` with default actions are recorded. A signal already recorded at a
  pre-spawn check prevents that run from starting a child. A signal recorded after the
  final check can still arrive before `spawn`, so that run may start a child. For a
  spawned run, the watcher triggers a polite stop when it sees the held signal. A signal
  first recorded after the watcher returns, including during sweeping or draining, can
  change an exit or output-limit result to `Interrupted` without triggering a polite stop;
  a timeout already triggered one. A run that spawned a child releases its hold after its
  final group-sweep attempt and bounded leader reap; on the normal path it also drains
  output for up to 2 s before release. A pre-spawn interruption or error releases any
  acquired hold without a child to sweep or reap. When the last live run releases its
  hold, the supervisor restores its previous actions and sends the recorded signal to its
  own process. When several arrive while runs are live, the last one recorded is the one sent
  again. A run whose pre-spawn check or watcher saw a signal reports that one, even if another
  arrives later; a run that first sees a signal as it releases its hold reports the last one
  recorded by then. A leader still pending after the reap wait has moved to the background
  collector and can outlive this boundary. If the process continues and the run returns an
  interrupted outcome, the caller should treat it as failed without retrying.
- **Every spawned child gets a final sweep attempt**, a clean exit included: `SIGKILL`
  to the group while its leader is unreaped, then a wait of at most 2 s and,
  unless `ECHILD` already showed the leader was reaped elsewhere, a
  nonblocking reap. No group signal is sent after the reap. A pending leader transfers
  to the background collector, which retries collection without signalling. For a
  returned outcome for a spawned child, `Outcome::swept` is true when nothing but the leader
  was left in the group (see [Limits](#limits) for how each platform tells) and the leader was
  reaped. It is also true when a held signal prevented spawn; it is false when cleanup could
  not be verified.
  Later collection does not change it. A drop guard attempts the same sweep and bounded
  reap on a panic or an early return.
- **Output is never lost silently.** After the sweep attempt and bounded reap, the
  normal path gives the readers up to 2 s to reach end of file. A pipe still held then
  (for example, by a process that left the group) is returned with what was read and
  `complete: false`. The held pipe does not change `End`, so `End::Exited` still carries
  the real status. An interrupted read is retried.
- **Failures to start or supervise a child** carry the program and an `io::Error`,
  so "not installed" (`ErrorKind::NotFound`) is distinguishable. A timeout, an
  output overflow and an interruption are outcomes.

## The environment

`env::allow(&mut command, &["PATH", "HOME"])` clears the environment and copies each named
variable that is set. `env::Allow` adds a prefix to pass and a prefix never to pass (a
tool's own override variables), and `apply_from` takes a snapshot instead of this process's
environment. The crate ships no list of names.

## Limits

- A descendant that leaves the group, with `setsid`, `setpgid` or by daemonizing, is not
  swept. The crate does not see it, so it does not make `Outcome::swept` false. A leader
  that moved itself to another group does: `swept` is then false. A stopped member of
  the group is continued during the polite stop so it can act on the pending
  `SIGTERM`. A running member can observe `SIGCONT` if it handles that signal.
- A `pre_exec` hook of the caller's that changes the child's group or session runs after
  the crate set the group, and undoes the isolation.
- If the leader is still pending after the bounded reap wait, the run transfers it
  to the shared collector. That leader may be reaped after the run and signal-hold
  boundary; the collector never signals it, and its later collection cannot change
  `Outcome::swept`.
- `SIGKILL`, a crash or the default action of `SIGQUIT` can end the supervising
  process before it cleans up. Ignored signals and custom handlers keep the
  caller's action.
- Such a descendant can keep a reader (or stdin writer) thread, with its pipe, after the
  run returns. A reader keeps none of what it reads by then: under `Cap::truncate` it reads
  on and discards until the pipe closes, and under `Cap::kill` it closes the pipe at the next
  bytes it reads. The crate is sized for command-line tools.
- The grace after `SIGTERM` waits at most the configured duration and ends early when
  the leader exits. The run then attempts the final `SIGKILL` sweep, waits up to 2 s for
  the leader and, unless `ECHILD` already showed the leader was reaped elsewhere,
  tries a nonblocking reap; `Outcome::swept` reports whether cleanup was
  verified.
- Before spawn, each run reserves one of 64 slots shared with late children, and gives it
  up as soon as its leader is collected. Exhaustion returns `Error::Spawn` with `WouldBlock`.
  One worker serves the process lifetime. Failure to start that worker prevents this and
  future spawns.
- After attempting `SIGKILL`, the guard waits up to 2 s and, unless `ECHILD`
  already showed the leader was reaped elsewhere, tries a nonblocking
  reap even after a missed exit probe. On normal return, error or unwind the worker
  retains any pending child and polls without signalling until collection or process
  exit. A stalled child keeps its slot. Unverified cleanup leaves `Outcome::swept`
  false. A missing required status returns `Error::Spawn`.
- On macOS the run decides by the kernel's list of the group's members: `swept` is true only
  when the exited, unreaped leader is the only one. While others remain it signals the group
  again, within the same 2 s it waits for the leader. A member this process may not signal
  makes `swept` false, and so does a killed member that its own parent, outside the group, has
  not reaped. On Linux a `SIGKILL` that the group took is enough, and a successful signal can
  leave members alive that the supervisor may not signal.
- A deadline or grace longer than about ten years is treated as ten years.
- The deadline and the grace are measured on a clock that does not count the time the machine
  sleeps, on macOS and Linux: a run that spans a sleep ends that much later by the wall clock.
- Sending this process `SIGTERM` ends all of it, not one run (see
  [Stopping one run](#stopping-one-run) for that). It works only while that signal has its
  default action. The signal is held for the whole process, so every live run in it stops its
  child. When the last live run ends, the signal is sent on to the process, before that run
  returns, and the default action ends the process.
- Set the process actions for `SIGINT`, `SIGTERM` and `SIGHUP` before starting
  supervised runs. Change those actions only when no runs are live.
- A host that takes those signals with `sigwait` or `signalfd` keeps them, and runs do
  not see them.
- Precondition: `SIGPIPE` is ignored, as Rust programs leave it. With the default action
  restored, a child that stops reading its input ends the supervising process.
- Precondition: the calling process reaps its children only through this crate: no other
  waiter, and `SIGCHLD` is neither ignored nor set with `SA_NOCLDWAIT`.
- Linux and macOS only. On any other platform every run returns `Error::Unsupported`; there
  is no weaker fallback.

## What it leaves to others

`cw-supervise` runs one command to its end within bounds, synchronously. It deliberately
does not offer what these do:

- `process-wrap`, `command-group`: wrappers and handles the caller drives, Windows job
  objects and async use.
- `shared_child`: a handle several threads can wait on and kill through.
- `duct`: pipelines and redirections.
- `tokio::process`: asynchronous I/O and streaming readers.
- systemd or cgroup kill: containment of the whole process tree. A process group is not
  that, as the limits above say.

## Errors

`cw_supervise::Error` stands alone, with no kind and no code: an adopter maps `Spawn` and
`Unsupported` to its own `Kind` and code in its `From` impl. It is not `#[non_exhaustive]`.

## Example

```sh
cargo run -p cw-supervise --example run_with_deadline
```

In a project of your own, add what it uses and copy the file to `examples/`:

```sh
cargo add cw-supervise
```

## License

MIT.
