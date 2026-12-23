# Changelog

## Unreleased

### Changed

- The `-journal` beside a database is held to the same checks as the `-wal` and `-shm`: a link,
  another user's file or one with a group or other permission bit is refused with `Error::File`.
  Give it the database's mode, `0600`.
- `Db::write`, `Db::open_writer` and `Db::checkpoint_truncate` fail with `Error::Sqlite`
  (`SQLITE_READONLY`) at the open when this process may not write the database file. A migrated
  database opened before, and the first write failed.
- A negative `PRAGMA user_version` is `Error::Incompatible` for every call, naming the value as an
  unsigned number. It was `Error::Sqlite` for all but `Db::preflight`.
- A failure to open the database file is `Error::Sqlite` from `Db::read_strict` too, and is no
  longer reported as `Error::WalUnavailable`.

### Fixed

- A write opens a database that a crash left in rollback mode, which the switch of a new database
  to WAL is for a moment. Every call failed on it until its journal was removed by hand. Readers
  still refuse it until a write has repaired it.
- A `-wal` with content beside an empty database file is `Error::Corrupt` for every call and is
  kept. `Db::read`, `Db::check` and the writers let SQLite delete it.
- `Db::read_strict` and `Db::read_snapshot` answer `Error::WalUnavailable`, as documented, when the
  log and its index do not match. They answered `Error::Sqlite` ("locking protocol"). SQLite's own
  retries still take about 10 seconds.
- A checkpoint that waits for a reader no longer keeps writers out while it waits, and a migration
  step's checkpoint goes on once another process has done the step.
- `Writer::checkpoint_truncate` fails at once with `Error::Sqlite` when the writer has an
  unfinished statement. It waited, then named another connection.
- `Db::read_snapshot` answers `Error::Missing` when the database file becomes empty while it opens.

### Documentation

- A `Writer` checks the schema version only while it opens. Its page shows the check to make after
  `BEGIN IMMEDIATE`.
- The README and rustdoc say what a power loss on macOS can lose, what a crash or damage leaves,
  what `Db::check` does not read, what truncating the log does not erase, and what is left out
  compared with other crates.
