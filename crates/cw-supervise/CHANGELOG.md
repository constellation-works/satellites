# Changelog

## Unreleased

### Changed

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
- A run frees its collector place as soon as its leader is collected, not after its
  output has drained.
