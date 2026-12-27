# Changelog

## 0.2.0

### Breaking

[Moving from 0.1](README.md#moving-from-01) says what to edit.

- The variants of `Error` with named fields, `Reply` and `Entry` are `#[non_exhaustive]`, so that
  a later compatible release can add a field. Match the fields with `..`. A program can no longer
  build one. A test can no longer build a rare variant to check the code a program gives it; it
  brings the situation about instead, or leaves the completeness of the match to the compiler.

## 0.1.2

### Added

- `Call::operand` places a value that is neither a revision nor a path, such as a URL or a
  refspec, after `--`.
- `Rev` can be made from an `&ObjectId`.

### Changed

- Raised minimum version: `cw-supervise` 0.1.2.

### Documentation

- `Rev` and `Call::rev` say what is checked and how to name a commit for sure.

## 0.1.1

### Changed

- Raised minimum versions: `cw-base` and `cw-supervise` 0.1.1.
- `Git::entry` refuses a path with a `.` or `..` component, an empty component or a leading `/`
  with `Error::NotFile`, and `Git::entries` and `Git::entries_limited` refuse such a directory with
  `Error::NotDirectory`, before Git starts. Trailing slashes are read as before. Git rewrote some
  of these spellings, so `Git::entry` answered a path such as `docs/../a` or `docs//a`: pass the
  path as the tree holds it. A listing of an absent directory in such a spelling used to answer
  empty and is now refused.
- `Git::entry` returns `Error::Unreadable` when Git's reply names a different path from the one
  asked for. On macOS a path outside ASCII is not compared, since Git may compose it.
- The sealed profile sets `GIT_ATTR_NOSYSTEM=1`, so system attributes are not read, and pins
  `log.showSignature=false`.
- Documentation: a root or ceiling with a `..` component is not physically resolved, and
  discovery is then not confined to it.
