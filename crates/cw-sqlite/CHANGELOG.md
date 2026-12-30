# Changelog

## Unreleased

### Breaking

- The re-exported `rusqlite` is now 0.44. Custom `ToSql` implementations must
  migrate from returning `ToSqlOutput` to assigning their value to the `Assign`
  destination passed to `to_sql`. SQLite errors also expose `extended_code` as
  `NonZeroI32`; use `.get()` where an `i32` is needed. See the [upstream definition](https://github.com/rusqlite/rusqlite/blob/v0.44.0/src/types/to_sql.rs).

### Changed

- Bundled SQLite is now 3.55.0.

### Documentation

- Clarified that `Db::write` and migration steps are checked for SQLite autocommit mode after
  successful return, and that a replacement transaction still open at the check is not detected.
  SQLite changes committed before `Error::TransactionEnded` remain.
- Clarified that a replacement transaction still open at that check bypasses
  `Error::TransactionEnded`, and that the commit which follows on the normal path, for a
  `Db::write` callback or a migration step, can itself fail in SQLite and be returned instead.
- Listed `Error::ReadOnly` in the `Db::write` and `Db::open_writer` rustdoc when SQLite opens the
  main database read-only.

## 0.3.0

### Breaking

[Moving from 0.2](README.md#moving-from-02) says what to edit.

- The variants of `Error` with named fields are `#[non_exhaustive]`, so that a later compatible
  release can add a field. Match the fields with `..`. A program can no longer build one;
  `Error::sqlite` still makes `Locked`, `Corrupt` and `Sqlite`. A test can no longer build a rare
  variant to check the code a program gives it; it brings the situation about instead, or leaves
  the completeness of the match to the compiler.
- Three new cases, each for a condition that hid behind another one. A match that names every case
  needs an arm for each.
  - `Error::RollbackJournal`, of `Kind::Refused`: `Db::preflight` and `Db::read_snapshot` found
    another tool's `-journal` beside the database. It was `Error::NotWal`, of `Kind::Io`, so the code
    that a program shows its users for such a store changes. `Error::NotWal` now holds only a mode
    that SQLite reported.
  - `Error::ReadOnly`, of `Kind::Refused`: this process may not write the database file. A writer
    reported it as `Error::Sqlite` with `SQLITE_READONLY`; `Db::read_snapshot` with a sidecar missing
    reported whatever SQLite's lock failed with. It was of `Kind::Io`.
  - `Error::TransactionEnded`, of `Kind::Internal`: a `Db::write` callback or a migration step
    returned successfully while SQLite reported autocommit mode, so no transaction was open at the
    check. A replacement transaction still open at that check is not detected. It was
    `Error::Sqlite` or `Error::Migration` with `SQLITE_MISUSE`.
- With `-wal` or `-shm` missing, `Db::read_strict` can now answer `Error::Corrupt` for a file
  that is not a database or has damage visible to its SQLite header/schema probe. It does not
  inspect every table or index page: `WalUnavailable` does not certify data pages. A `-journal`
  suppresses the probe; with a nonempty `-wal`, only a file SQLite identifies as not a database
  is reported corrupt. It still creates and changes no file, subject to the
  [sidecar-disappearance race and same-process shared-index limits](README.md#what-it-fixes).

## 0.2.1

### Fixed

- `Db::preflight` answered `Error::Corrupt` for a sound store whose process stopped in the middle of a
  checkpoint that made the file grow. The log still holds every page then, and the versions in it
  decide now.

### Documentation

- The example is named `note_store`, was `note`, and works under any umask, and the README says what
  it needs in a project of your own.

## 0.2.0

### Breaking

[Moving from 0.1](README.md#moving-from-01) says what to check.

- **SQL that ran with 0.1.1 can fail.** Every connection the crate opens now has SQLite's defensive
  mode on, `trusted_schema` off and `cell_size_check` on, before its first SQL. This affects a
  program that
  - uses its own SQL function, or a virtual table not marked harmless (a `pragma_` table among
    them), in a view, trigger, constraint, generated column or index: SQLite answers "unsafe use
    of". Register the function with `SQLITE_INNOCUOUS`, or query it directly;
  - sets `writable_schema` or `schema_version`, sets `journal_mode = OFF`, or writes the shadow
    tables of a virtual table such as FTS5: SQLite refuses or ignores it.

  FTS5, its triggers and SQLite's built-in functions work as before. To go back, set the options
  on the connection:
  `writer.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, true)` and
  `writer.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, false)`. A migration step can do the
  same on its transaction.
- The `-journal` beside a database is held to the same checks as the `-wal` and `-shm`: a link,
  another user's file or one with a group or other permission bit is refused with `Error::File`.
  Give it the database's mode, `0600`.

### Changed

- Raised minimum versions: `cw-base` and `cw-fs` 0.1.1, `rustix` 1.1.6.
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
