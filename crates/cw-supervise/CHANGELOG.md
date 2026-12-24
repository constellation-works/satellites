# Changelog

## Unreleased

### Added

- `Run::stoppable` returns a `StoppableRun` and a `StopHandle`, with which another thread stops
  that one run while the process and its other runs carry on. The run returns `Finish::Ended` with
  the `Outcome` as before, or `Finish::Stopped`. `Run::run`, `End` and `Outcome` are unchanged.

## 0.1.1

### Changed

- At most 64 runs in a process can hold a place for a child at once. Past that `Run::run` returns
  `Error::Spawn` with `std::io::ErrorKind::WouldBlock` without starting a child. Run fewer at
  once, or try again after one finishes.
- A leader still alive 2 s after its `SIGKILL` is handed to one background thread,
  `cw-supervise-reap`, which collects it when it exits and keeps its place until then. It stayed a
  zombie until the process ended before. The thread starts with the first run, lasts as long as
  the process and blocks every signal it can; if it cannot start, later runs fail with
  `Error::Spawn`.
- An empty prefix given to `env::Allow::prefix` now passes no variable. An empty
  `deny_prefix` still denies every variable.
- When a run's capture has been taken and a pipe is still held, the reader keeps
  nothing more; under `Cap::kill` it closes the pipe at the next bytes it reads.
- On macOS `Outcome::swept` is `true` only when the kernel's member list shows the exited
  leader alone in its group, and the group is signalled again until it does, within the 2 s
  already waited for the leader. A caller can see three differences: a member this process
  may not signal now makes `swept` `false`; those 2 s also cover the group; and a killed
  member that its parent outside the group has not reaped counts as remaining.
- The `Debug` output of a `Run` no longer holds the command's arguments, the values of its
  variables or the input. It names the program and the variables, and gives counts and lengths.
- The README and rustdoc state that the deadline and grace do not count the time the machine
  sleeps.
- The README and rustdoc state how another thread stops a run with `SIGTERM`, and that the
  process then ends.

### Fixed

- `Outcome::swept` is `false` when the leader moved to another process group.
- On macOS a child being forked as the group is swept is ended too.
- On macOS a stopped leader is told from an ended one by a single wait, so a leader
  continued at that moment is not taken to have ended.
