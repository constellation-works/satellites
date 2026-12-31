//! What a database operation fails with.
//!
//! `Display` carries only this layer's sentence; the SQLite or file cause
//! stays on [`std::error::Error::source`]. The calling unit wraps this in its
//! own typed error and names the stable code; [`Error::kind`] is the
//! classification, decided once here.

use cw_base::Kind;
use rusqlite::ErrorCode;
use std::path::{Path, PathBuf};

/// Why a database operation failed or was refused.
///
/// Not `#[non_exhaustive]`: a unit that wraps it gives every variant a
/// stable code, so adding a variant is meant to break its match.
///
/// Each variant with named fields is `#[non_exhaustive]`: match them with
/// `..`, because a compatible release may add a field.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The database file or a `-wal`, `-shm` or `-journal` file beside it was
    /// refused or could not be inspected or created: a link, another user's,
    /// open to a group or other permission bit, or an I/O failure.
    #[error(transparent)]
    File(#[from] cw_fs::Error),
    /// The database does not exist yet, or (for a reader) holds nothing yet:
    /// version 0 with no table, index, view or trigger, as a first writer's
    /// database is until its first migration step commits. Neither a reader
    /// nor [`crate::Db::checkpoint_truncate`] creates one.
    #[non_exhaustive]
    #[error("{} does not exist yet; nothing has been written to it", path.display())]
    Missing {
        /// The database file.
        path: PathBuf,
    },
    /// A strict read ([`crate::Db::read_strict`]) was refused: the database's
    /// write-ahead log files are missing or need recovery. See
    /// [`crate::Db::read_strict`] for the limits on its no-file-change promise.
    ///
    /// `missing` lists the `-wal` and `-shm` files that do not exist, and is
    /// empty when both exist but SQLite could not use them as they are, the
    /// `-shm` needing recovery or a file unreadable (`source` is then
    /// SQLite's error). Nothing was
    /// created, and no row was given: the main file alone may lack committed
    /// pages, so it is not read in place of the log. With a missing sidecar,
    /// a diagnostic SQLite header/schema probe can report [`Error::Corrupt`].
    /// It does not inspect every table or index page, so this error does not
    /// certify data pages. A rollback journal suppresses the probe; with a
    /// nonempty WAL only a file identified as not a database is corrupt.
    /// An ordinary
    /// [`crate::Db::read`] or [`crate::Db::write`] of the same database
    /// creates or rebuilds the files, after which a strict read can succeed.
    ///
    /// [`crate::Db::preflight`] returns it, with `missing` empty, for a
    /// `-wal` in a log format version the crate does not know, which SQLite
    /// refuses too; `source` names the version.
    #[non_exhaustive]
    #[error(
        "{} cannot be read without creating or changing files: its write-ahead log files ({}) are missing or need recovery; an ordinary read or write of it creates or rebuilds them",
        path.display(),
        wal_files(missing)
    )]
    WalUnavailable {
        /// The database file.
        path: PathBuf,
        /// The `-wal` and `-shm` files that do not exist, named beside `path`
        /// as the caller gave it, even when the directory is reached through
        /// a link.
        missing: Vec<PathBuf>,
        /// SQLite's error, when the files exist but cannot be used as they are.
        #[source]
        source: Option<rusqlite::Error>,
    },
    /// Another connection held the database past the lock wait.
    ///
    /// It names no holder. SQLite's locks are byte-range locks on the
    /// database and its `-shm` that record no owner, and recording one beside
    /// them would be a write by every connection, readers included, which
    /// readers here never make.
    ///
    /// It comes once the call's lock wait has passed by the clock: see
    /// [`crate::Db::lock_wait`].
    #[non_exhaustive]
    #[error("{} is locked by another connection; retry when it finishes", path.display())]
    Locked {
        /// The database file.
        path: PathBuf,
        /// SQLite's busy or locked error.
        #[source]
        source: rusqlite::Error,
    },
    /// The file is not a SQLite database, or SQLite found it damaged.
    #[non_exhaustive]
    #[error("{} is not a valid SQLite database", path.display())]
    Corrupt {
        /// The database file.
        path: PathBuf,
        /// SQLite's error.
        #[source]
        source: rusqlite::Error,
    },
    /// `PRAGMA quick_check` reported problems.
    #[non_exhaustive]
    #[error("{} failed its integrity check: {}", path.display(), problems.join("; "))]
    CheckFailed {
        /// The database file.
        path: PathBuf,
        /// Each line `quick_check` reported.
        problems: Vec<String>,
    },
    /// The database's saved `user_version` is past the number of migration
    /// steps this build supports. A newer build may have migrated it, or a
    /// migration in this build may have set and committed that version
    /// itself. It is refused for reads and writes, and left as it is. From
    /// [`crate::Db::preflight`], `found` is the lowest version any reader
    /// can see.
    #[non_exhaustive]
    #[error(
        "{} has saved schema version {found}, but this build supports up to {supported}; if the database was migrated by a newer build, upgrade this tool; otherwise check how the saved version was set",
        path.display()
    )]
    Incompatible {
        /// The database file.
        path: PathBuf,
        /// The database's `user_version`.
        found: u32,
        /// How many migration steps this build has.
        supported: u32,
    },
    /// [`crate::Db::preflight`] could not show which version readers see: a
    /// newer build's migration is committed to the database's write-ahead
    /// log and may not have taken effect yet. Readers see a version between
    /// `low`, which this build knows, and `high`, which it does not.
    ///
    /// The files cannot show whether the log's last transaction is visible
    /// to readers yet. Usually it is, and the database is newer; it may also
    /// be a commit whose writer is still syncing it, or died there, which a
    /// recovery can still accept. Either way a newer build has written its
    /// migration into the log, so a caller stops as it does for
    /// [`Error::Incompatible`], whose kind this shares. Nothing was written.
    #[non_exhaustive]
    #[error(
        "{}: a migration to schema version {high} is written to its write-ahead log and may not have taken effect yet, so whether it is newer than this build is uncertain; readers may still see version {low}; this build knows versions up to {supported}; nothing was written; upgrade this tool",
        path.display()
    )]
    Unsettled {
        /// The database file.
        path: PathBuf,
        /// The lowest version a reader can see now, which this build knows.
        low: u32,
        /// The highest version a reader can see, now or after a recovery:
        /// the version the log's last transaction records.
        high: u32,
        /// How many migration steps this build has.
        supported: u32,
    },
    /// The database could not be put in WAL mode, or left it: the filesystem
    /// does not support it (some network filesystems), or something else
    /// holds the database in another mode.
    #[non_exhaustive]
    #[error("{} stayed in journal mode {mode}, not WAL", path.display())]
    NotWal {
        /// The database file.
        path: PathBuf,
        /// The journal mode SQLite reported.
        mode: String,
    },
    /// A `-journal` is beside the database: a transaction of another tool, in
    /// SQLite's rollback mode, may be unfinished there, and the main file may
    /// hold its pages. [`crate::Db::preflight`] and
    /// [`crate::Db::read_snapshot`] return it and change nothing.
    ///
    /// An ordinary [`crate::Db::write`] makes SQLite play an unfinished
    /// journal back to the last commit.
    #[non_exhaustive]
    #[error(
        "{} has a rollback journal beside it: a transaction of another tool may be unfinished; finish it with that tool, or open the database for writing once",
        path.display()
    )]
    RollbackJournal {
        /// The database file.
        path: PathBuf,
    },
    /// This process may not write the database file, and the call needs to:
    /// a writer, or [`crate::Db::read_snapshot`] with the `-wal` or `-shm`
    /// missing, which then takes SQLite's exclusive lock.
    ///
    /// Read it with [`crate::Db::read`], which may create the `-wal` and
    /// `-shm`, or make the file writable. If a writer returned this error,
    /// [`crate::Db::read_strict`] can still read the database when both
    /// sidecars are present and usable; it does not need to write the main
    /// file. When [`crate::Db::read_snapshot`] returned this error because a
    /// sidecar is missing, `read_strict` refuses the database too.
    ///
    /// The crate asked before it tried, so there is no SQLite error behind
    /// it. A failure SQLite reports itself, such as a file that cannot be
    /// opened at all, stays [`Error::Sqlite`].
    #[non_exhaustive]
    #[error(
        "{} may not be written by this process; make the file writable, or open the database for an ordinary read",
        path.display()
    )]
    ReadOnly {
        /// The database file.
        path: PathBuf,
    },
    /// The callback of [`crate::Db::write`], or a migration step, returned
    /// successfully while SQLite reported the connection in autocommit mode,
    /// so no transaction was open when it returned.
    ///
    /// The transaction is the crate's to manage: a callback or migration step
    /// must not run transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`, or
    /// releasing its outer savepoint). After a callback or step returns, the
    /// crate decides the outcome as follows:
    ///
    /// | Return | SQLite transaction state | Outcome |
    /// |---|---|---|
    /// | `Err` | Open, ended, or replaced | Returns error; rolls back open tx |
    /// | `Ok` | Original still open | Normal path: writes version (step), commits |
    /// | `Ok` | Original ended; autocommit | `TransactionEnded`; no commit or version |
    /// | `Ok` | Replacement closed; autocommit | `TransactionEnded`; no commit or version |
    /// | `Ok` | Replacement still open | Bypasses error; writes version (step), commits |
    ///
    /// - **Unsuccessful callback or step (`Err`).** The post-return autocommit
    ///   check does not run. [`crate::Db::write`] returns the callback's own
    ///   error; the migration runner classifies the error as [`Error::Locked`]
    ///   (busy/locked), [`Error::Corrupt`] (corrupt/not-a-database), or
    ///   [`Error::Migration`] (with the step's 1-based position). Dropping the
    ///   transaction rolls back whatever transaction is still open; the crate
    ///   does not commit or write `user_version`.
    /// - **Success (`Ok`) with the original transaction still open.** In this
    ///   ordinary case the autocommit check passes. A migration step writes
    ///   `PRAGMA user_version` to its 1-based position (classified as
    ///   [`Error::Locked`], [`Error::Corrupt`], or [`Error::Migration`] on
    ///   failure), and both [`crate::Db::write`] and a migration step commit.
    /// - **Success (`Ok`) with no transaction left (autocommit).** Both ending
    ///   the original transaction without starting another and opening a
    ///   replacement transaction that is closed before return leave SQLite in
    ///   autocommit mode at the check. The call returns
    ///   [`Error::TransactionEnded`] (`step: None` for [`crate::Db::write`],
    ///   `step: Some(position)` for a migration step), committing nothing and
    ///   writing no `user_version`.
    /// - **Success (`Ok`) with a replacement transaction still open.** The
    ///   post-return check inspects only autocommit mode, so a still-open
    ///   replacement is not detected and [`Error::TransactionEnded`] is
    ///   bypassed. The call proceeds on the normal path: a migration step
    ///   writes `PRAGMA user_version` in that replacement (classified as above
    ///   on failure), and both [`crate::Db::write`] and a migration step
    ///   commit it.
    /// - **Possible commit failure.** Taking the normal commit path (original
    ///   or replacement still open) does not guarantee the commit succeeds:
    ///   SQLite can still reject `COMMIT` (for example, on a deferred
    ///   foreign-key violation accepted while a replacement transaction was
    ///   open), returning [`Error::Locked`], [`Error::Corrupt`], or
    ///   [`Error::Sqlite`] instead.
    /// - **Previously committed effects (including `user_version`).** Neither
    ///   an `Err` return, nor [`Error::TransactionEnded`], nor a failed
    ///   `COMMIT` undoes changes SQLite had already committed before the
    ///   return or failure. Committed schema changes, committed rows, and any
    ///   `user_version` the callback or step set and committed itself stay;
    ///   what was rolled back is gone. For a migration step, if `user_version`
    ///   did not move, the next open runs the step again over those committed
    ///   changes; if the step moved `user_version` to a version this build's
    ///   list reaches, the next open continues from that value; if it moved
    ///   past this build's steps, the next open fails with
    ///   [`Error::Incompatible`] before any step runs. Returning this error
    ///   does not say what became of the changes; read the database to find
    ///   out.
    #[non_exhaustive]
    #[error(
        "{} on {} returned successfully after its transaction ended",
        whose_transaction(*step),
        path.display()
    )]
    TransactionEnded {
        /// The database file.
        path: PathBuf,
        /// The migration step's version, its 1-based position in the list;
        /// `None` for a write.
        step: Option<u32>,
    },
    /// A migration step failed. The crate did not commit its transaction or
    /// write its `user_version`; what was still in that transaction is rolled
    /// back. What SQLite had already committed stays (for example, a row
    /// committed before failing remains while the schema and `user_version`
    /// stay unchanged if neither was committed); read the database to find
    /// out. See [`Error::TransactionEnded`] for the full transaction outcome
    /// table.
    #[non_exhaustive]
    #[error("migration step {step} of {} failed", path.display())]
    Migration {
        /// The database file.
        path: PathBuf,
        /// The step's version: its 1-based position in the list.
        step: u32,
        /// SQLite's error, or the step function's.
        #[source]
        source: rusqlite::Error,
    },
    /// Any other SQLite failure.
    #[non_exhaustive]
    #[error("cannot {action} {}", path.display())]
    Sqlite {
        /// What was being attempted, as a verb phrase ("open", "commit to").
        action: &'static str,
        /// The database file.
        path: PathBuf,
        /// SQLite's error.
        #[source]
        source: rusqlite::Error,
    },
}

impl Error {
    /// Classify a `rusqlite` error from `action` on the database at `path`:
    /// busy or locked is [`Error::Locked`], not-a-database or corrupt is
    /// [`Error::Corrupt`], anything else [`Error::Sqlite`].
    ///
    /// For the statements a project runs inside [`crate::Db::write`], on a
    /// [`crate::Writer`] or on a [`crate::Reader`], so its failures are
    /// classified as this crate's own.
    #[must_use]
    pub fn sqlite(action: &'static str, path: &Path, source: rusqlite::Error) -> Self {
        let path = path.to_path_buf();
        if is_busy(&source) {
            Self::Locked { path, source }
        } else if is_corrupt(&source) {
            Self::Corrupt { path, source }
        } else {
            Self::Sqlite {
                action,
                path,
                source,
            }
        }
    }

    /// A failed migration step, unless SQLite's error is a lock or a
    /// damaged file, which keep their own classes.
    pub(crate) fn migration(path: &Path, step: u32, source: rusqlite::Error) -> Self {
        if is_busy(&source) || is_corrupt(&source) {
            Self::sqlite("migrate", path, source)
        } else {
            Self::Migration {
                path: path.to_path_buf(),
                step,
                source,
            }
        }
    }

    /// How this failure is classified. Exhaustive, so a new variant decides.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::File(error) => error.kind(),
            Self::Missing { .. } => Kind::NotFound,
            Self::WalUnavailable { .. } | Self::RollbackJournal { .. } | Self::ReadOnly { .. } => {
                Kind::Refused
            }
            Self::TransactionEnded { .. } => Kind::Internal,
            Self::Locked { .. } => Kind::Busy,
            Self::Corrupt { .. } | Self::CheckFailed { .. } => Kind::Corrupt,
            Self::Incompatible { .. } | Self::Unsettled { .. } => Kind::Incompatible,
            Self::NotWal { .. } | Self::Migration { .. } | Self::Sqlite { .. } => Kind::Io,
        }
    }
}

/// `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Who ended the transaction, to begin a sentence with.
fn whose_transaction(step: Option<u32>) -> String {
    step.map_or_else(
        || String::from("a write"),
        |step| format!("migration step {step}"),
    )
}

/// The names of the missing files, or what a reader says when both exist.
fn wal_files(missing: &[PathBuf]) -> String {
    if missing.is_empty() {
        return String::from("-wal and -shm exist, but cannot be used as they are");
    }
    let names: Vec<String> = missing
        .iter()
        .filter_map(|file| file.file_name())
        .map(|name| format!("{} is missing", name.to_string_lossy()))
        .collect();
    names.join(", ")
}

/// Another connection holds the database.
pub(crate) fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// The file is not a database or is damaged.
fn is_corrupt(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt)
    )
}

/// The file is no database at all, rather than a damaged one.
pub(crate) fn is_no_database(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::NotADatabase)
}

/// SQLite could not open or recover the WAL read-only: the `-wal` or `-shm`
/// file is missing or unreadable and the directory is not writable. A
/// rollback journal to play back is not the WAL's.
pub(crate) fn is_wal_unreadable(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::CannotOpen | ErrorCode::ReadOnly)
    ) && !needs_rollback(error)
}

/// A crash in rollback mode left a journal, which a read-only connection
/// cannot play back.
pub(crate) fn needs_rollback(error: &rusqlite::Error) -> bool {
    error
        .sqlite_error()
        .is_some_and(|error| error.extended_code == rusqlite::ffi::SQLITE_READONLY_ROLLBACK)
}

/// SQLite used up its own retries for a WAL read mark.
pub(crate) fn is_protocol(error: &rusqlite::Error) -> bool {
    error.sqlite_error_code() == Some(ErrorCode::FileLockingProtocolFailed)
}

/// The error for a database that lost its pages while its log still holds
/// some.
pub(crate) fn lost_pages() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
        Some(String::from(
            "the database file is empty, but its write-ahead log holds data",
        )),
    )
}

/// The error for a WAL truncate checkpoint attempted inside an open transaction.
pub(crate) fn inside_transaction() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISUSE),
        Some(String::from(
            "cannot checkpoint the write-ahead log inside an open transaction",
        )),
    )
}

/// The error when `PRAGMA wal_checkpoint(TRUNCATE)` reported `busy != 0` past
/// the call's lock wait.
pub(crate) fn checkpoint_busy() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        Some(String::from(
            "the write-ahead log checkpoint was blocked by another connection",
        )),
    )
}

/// The error for a schema preflight whose files kept changing past the
/// call's lock wait.
pub(crate) fn preflight_busy() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_BUSY),
        Some(String::from(
            "the database's files kept changing while the schema preflight read them",
        )),
    )
}

/// The error for a write-ahead log in a format version this build cannot
/// read, as SQLite refuses one.
pub(crate) fn unknown_wal_version(version: u32) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CANTOPEN),
        Some(format!(
            "the write-ahead log is in format version {version}, which this build does not know"
        )),
    )
}
