# Changelog

## Unreleased

### Changed

- `landlock::Boundary::grants` accepts a wildcard read exclusion whose directory would lie beneath
  a regular file, such as `/app/notes.txt/cache/*.env`. Nothing can exist there, so the rule matches
  nothing, as it already did for a directory that does not exist. It used to return
  `Error::Unresolved` and refuse the boundary. A directory that cannot be resolved for another
  reason, such as a link loop, is still refused.
- `bwrap::Plan::rules` takes a deny without a wildcard for a path beneath a regular file, such as
  `!/app/notes.txt/cache`, as one for an absent path. Where no writable mount reaches it the plan
  is accepted and the deny is not listed; where one does it is refused, or listed, with that
  reason. It used to be refused, or listed, everywhere as a path that cannot be inspected. A rule
  that leads to the file through a link or a `..` still is.

### Security

- `bwrap::Plan::rules` refuses, or lists, a deny for an absent path or with a wildcard also when a
  name on the path's way is looked up in a writable directory, wherever that name leads. An example
  is `!/work/link/cache` where `/work` is writable and `link` leads outside it. It used to accept
  such a deny. A caller that meets this can write the rule with the resolved path.

## 0.1.0

First release: path rules, the descriptor hand-off, Linux Landlock, Linux Bubblewrap, macOS
Seatbelt and a call broker. Landlock rulesets are Linux only, Bubblewrap confines on Linux only,
Seatbelt on macOS only, and the broker answers on Linux and macOS; the README's
[Platforms](README.md#platforms) section says what builds elsewhere. Read
[What it does not promise](README.md#what-it-does-not-promise) before relying on it.
