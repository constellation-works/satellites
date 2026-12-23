# Changelog

## Unreleased

### Changed

- `landlock::Boundary::grants` accepts a wildcard read exclusion whose directory would lie beneath
  a regular file, such as `/app/notes.txt/cache/*.env`. Nothing can exist there, so the rule matches
  nothing, as it already did for a directory that does not exist. It used to return
  `Error::Unresolved` and refuse the boundary. A directory that cannot be resolved for another
  reason, such as a link loop, is still refused.

## 0.1.0

First release: path rules, the descriptor hand-off, Linux Landlock, Linux Bubblewrap, macOS
Seatbelt and a call broker. Landlock rulesets are Linux only, Bubblewrap confines on Linux only,
Seatbelt on macOS only, and the broker answers on Linux and macOS; the README's
[Platforms](README.md#platforms) section says what builds elsewhere. Read
[What it does not promise](README.md#what-it-does-not-promise) before relying on it.
