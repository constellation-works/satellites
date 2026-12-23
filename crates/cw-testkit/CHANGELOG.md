# Changelog

## 0.1.1

### Changed

- Raised minimum version: `rustix` 1.1.6.
- A temporary directory whose path, as given or resolved, holds the `PATH` separator is refused
  with `Error::PathSeparatorInRoot` before anything is created. A link to such a directory is
  now refused. The error names that directory rather than a `bin/` path under it.
- A golden that exists and is not a regular file is an `Error::Io`, when comparing and when
  updating.
- Documentation: what a child command still sees of the machine, what the goldens folder and
  the temporary directory are trusted for, and that the repository's hostile-environment script
  runs the command with a umask of `0002`.
