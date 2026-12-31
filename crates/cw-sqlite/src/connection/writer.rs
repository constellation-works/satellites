//! Opening a read-write connection, the owned [`Writer`] handle, and WAL
//! `TRUNCATE` checkpointing.

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, MAIN_DB, OpenFlags};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::deadline::{Deadline, WaitSwitch};
use super::reader::open_resolved;
use super::{create_if_missing, get_pragma, inspect, resolve, set_pragma, suspect_file};
use crate::error::{Error, Result, checkpoint_busy, inside_transaction, is_busy, needs_rollback};
use crate::migration;
use crate::migration::Step;

/// How often the switch to WAL is retried while another connection holds a
/// new database.
const WAL_RETRY: Duration = Duration::from_millis(20);

/// An owned, configured, migrated read-write connection, from
/// [`crate::Db::open_writer`]. It dereferences to the [`Connection`].
///
/// Use [`crate::Db::write`] for a single `IMMEDIATE` write transaction. Use
/// `Writer` when a caller needs to manage its own transaction scope across
/// savepoints, in-transaction reads, or post-commit WAL truncation.
///
/// The connection is returned outside any transaction (autocommit mode), with
/// SQLite's defensive mode, no trusted schema, `cell_size_check = ON`, WAL
/// mode, `synchronous = FULL`, `foreign_keys = ON`, `PersistWal`, optional
/// `secure_delete`, and all pending migrations applied. While opening, every
/// wait shares one call deadline; once returned, the connection keeps a
/// clock-bounded busy handler that gives each subsequent lock wait up to the
/// database's `lock_wait`. Do not replace the busy handler or set
/// `busy_timeout`.
///
/// The schema version is checked while the writer opens, and not again. A
/// newer build can migrate while a later `BEGIN` waits for its lock, so begin
/// each write with `BEGIN IMMEDIATE` and compare the version under the lock:
///
/// ```no_run
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// # let db = cw_sqlite::Db::new("/path/to/store.db", &[]);
/// use cw_sqlite::rusqlite::TransactionBehavior;
///
/// let mut writer = db.open_writer()?;
/// let opened_at = writer.version();
/// let tx = writer.transaction_with_behavior(TransactionBehavior::Immediate)?;
/// let now: u32 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
/// if now != opened_at {
///     return Err("saved schema version changed; check compatibility before writing".into());
/// }
/// // … the write …
/// tx.commit()?;
/// # Ok(())
/// # }
/// ```
///
/// `rusqlite`'s own `transaction` and `savepoint` begin deferred. When such a
/// transaction has read and then writes while another connection is writing,
/// SQLite fails it at once, without the lock wait, as [`Error::Locked`];
/// repeating the statement does not help, only a new transaction does.
#[derive(Debug)]
pub struct Writer {
    conn: Connection,
    path: PathBuf,
    lock_wait: Duration,
    version: u32,
    wait_switch: WaitSwitch,
}

impl Writer {
    /// The database's schema version (`PRAGMA user_version`) after opening and
    /// applying migrations.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// The underlying connection.
    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Run `PRAGMA wal_checkpoint(TRUNCATE)` outside any transaction, retrying
    /// while `busy != 0` until the database's `lock_wait` expires by the clock.
    ///
    /// For callers with [`crate::Db::secure_delete`] enabled that need erased
    /// pages gone from the persisted `-wal` file after commit. SQLite cuts the
    /// file to zero length; it does not overwrite the blocks the file had, which
    /// the file system or the drive may keep.
    ///
    /// It makes no version check of its own: the version was checked when this
    /// writer opened. A caller that writes afterwards makes its own check under
    /// `BEGIN IMMEDIATE`, as [`Writer`] describes.
    ///
    /// # Errors
    ///
    /// [`Error::Locked`] when another connection (a reader or a writer) blocks
    /// truncation past `lock_wait`; [`Error::NotWal`] when the connection is
    /// no longer in WAL mode; [`Error::Sqlite`] when called while this
    /// connection has an open transaction or an unfinished statement, or on any
    /// other SQLite failure;
    /// [`Error::Corrupt`] if SQLite reports damage.
    pub fn checkpoint_truncate(&self) -> Result<()> {
        let deadline = Deadline::after(self.lock_wait);
        let _paused = self.wait_switch.pause();
        checkpoint_truncate(&self.conn, &self.path, deadline)
    }

    /// Mutable access to the underlying connection, for callers that start
    /// `rusqlite` transactions or savepoints directly.
    #[must_use]
    pub fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Consume this handle and return the configured, migrated [`Connection`].
    ///
    /// The connection keeps its pragmas and clock-bounded per-wait busy
    /// handler.
    #[must_use]
    pub fn into_connection(self) -> Connection {
        self.conn
    }
}

impl Deref for Writer {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

impl DerefMut for Writer {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

/// What opening a writer does when the database file does not exist yet.
#[derive(Clone, Copy)]
enum Missing {
    /// Create the file `0600` before SQLite opens it.
    Create,
    /// Fail with [`Error::Missing`] without creating any file.
    Refuse,
}

/// Outcome of one `PRAGMA wal_checkpoint(TRUNCATE)` attempt.
pub(crate) enum CheckpointAttempt {
    /// `busy == 0`: every frame was checkpointed and the WAL truncated.
    Done,
    /// `busy != 0` or SQLite returned a busy/locked error.
    Busy(rusqlite::Error),
}

/// A read-write connection to the database at `path`, created `0600` when
/// missing, configured and migrated to the end of `migrations`. Keeps
/// `deadline` installed as the connection's busy handler for the rest of the
/// caller's single call.
pub(crate) fn open(
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    secure_delete: bool,
) -> Result<Connection> {
    let (conn, _version) = open_with(path, migrations, deadline, secure_delete, Missing::Create)?;
    Ok(conn)
}

/// A read-write connection to an existing database at `path`, refused with
/// [`Error::Missing`] when absent, configured and migrated to the end of
/// `migrations`. Keeps `deadline` installed for the rest of the call.
pub(crate) fn open_existing(
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    secure_delete: bool,
) -> Result<Connection> {
    let (conn, _version) = open_with(path, migrations, deadline, secure_delete, Missing::Refuse)?;
    Ok(conn)
}

/// An owned [`Writer`] handle to the database at `path`, created `0600` when
/// missing, configured and migrated under one `lock_wait` deadline, then
/// switched to a per-wait clock-bounded busy handler for later caller use.
pub(crate) fn open_handle(
    path: &Path,
    migrations: &[Step],
    lock_wait: Duration,
    secure_delete: bool,
) -> Result<Writer> {
    let deadline = Deadline::after(lock_wait);
    let (mut conn, version) =
        open_with(path, migrations, deadline, secure_delete, Missing::Create)?;
    let wait_switch = WaitSwitch::install(lock_wait, &mut conn)
        .map_err(|error| Error::sqlite("configure", path, error))?;
    Ok(Writer {
        conn,
        path: path.to_path_buf(),
        lock_wait,
        version,
        wait_switch,
    })
}

/// Shared open/inspect/configure/migrate path for all writers.
fn open_with(
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    secure_delete: bool,
    missing: Missing,
) -> Result<(Connection, u32)> {
    let real = resolve(path)?;
    let exists = inspect(&real)?;
    if !exists {
        match missing {
            Missing::Create => create_if_missing(&real)?,
            Missing::Refuse => {
                return Err(Error::Missing {
                    path: path.to_path_buf(),
                });
            }
        }
    }
    let mut conn = Connection::open_with_flags(
        &real,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(|error| Error::sqlite("open", path, error))?;
    // SQLite opens a file it may not write read-only, and says nothing.
    // Check this before probing an existing file: the probe opens through the
    // reader path, which in a writable directory creates `-wal`/`-shm` with the
    // database's read-only mode, and in a read-only directory with a nonempty
    // WAL fails with `Error::Sqlite` instead of `Error::ReadOnly`.
    if conn
        .is_readonly(MAIN_DB)
        .map_err(|error| Error::sqlite("open", path, error))?
    {
        return Err(Error::ReadOnly {
            path: path.to_path_buf(),
        });
    }
    if exists {
        refuse_newer_before_writing(path, &real, migrations, deadline)?;
    }
    let configure = |error| Error::sqlite("configure", path, error);
    suspect_file(&conn).map_err(configure)?;
    deadline.install(&mut conn).map_err(configure)?;
    let mut persist = 1;
    conn.file_control(
        rusqlite::DEFAULT_NAME,
        rusqlite::FileControl::PersistWal(&mut persist),
    )
    .map_err(configure)?;
    // Recheck the saved schema version on this connection, refusing it if it
    // is past this build's migration steps. A newer build may have migrated
    // it since the probe above. This runs before anything here changes the
    // database, the journal mode included. Until it passes, closing this
    // connection must not checkpoint either: a checkpoint after WAL recovery
    // rewrites the main file, even with the pages it already holds.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(configure)?;
    migration::refuse_newer(&conn, path, migrations)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)
        .map_err(configure)?;
    switch_to_wal(&conn, path, deadline)?;
    set_pragma(&conn, "synchronous", "FULL").map_err(configure)?;
    set_pragma(&conn, "foreign_keys", "ON").map_err(configure)?;
    if secure_delete {
        set_pragma(&conn, "secure_delete", "ON").map_err(configure)?;
    }
    let version = migration::run(&mut conn, path, migrations, deadline)?;
    Ok((conn, version))
}

/// Run one `PRAGMA wal_checkpoint(TRUNCATE)` attempt outside a transaction.
///
/// SQLite waits for readers with the write lock held, so the caller turns the
/// connection's busy handler off first and does the waiting between attempts,
/// when nothing is held.
pub(crate) fn try_checkpoint_truncate_once(
    conn: &Connection,
    path: &Path,
) -> Result<CheckpointAttempt> {
    if !conn.is_autocommit() {
        return Err(Error::sqlite(
            "checkpoint the write-ahead log of",
            path,
            inside_transaction(),
        ));
    }
    let result: rusqlite::Result<(i64, i64, i64)> = conn
        .prepare_cached("PRAGMA main.wal_checkpoint(TRUNCATE)")
        .and_then(|mut statement| {
            statement.query_row([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        });
    match result {
        Ok((0, log, checkpointed)) if log >= 0 && checkpointed >= 0 => Ok(CheckpointAttempt::Done),
        Ok((0, _, _)) => {
            // SQLite returns (0, -1, -1) either when the database is not in
            // WAL mode or when a WAL-mode database has no active WAL yet
            // (for example a brand-new 0-page file with no migrations).
            let mode = get_pragma::<String>(conn, "journal_mode", None)
                .map_err(|error| Error::sqlite("checkpoint the write-ahead log of", path, error))?;
            if mode.eq_ignore_ascii_case("wal") {
                Ok(CheckpointAttempt::Done)
            } else {
                Err(Error::NotWal {
                    path: path.to_path_buf(),
                    mode,
                })
            }
        }
        Ok(_) => Ok(CheckpointAttempt::Busy(checkpoint_busy())),
        // No other connection shares this one's cache, so "locked" is this
        // connection's own unfinished statement: waiting cannot end it.
        Err(error) if error.sqlite_error_code() == Some(ErrorCode::DatabaseLocked) => {
            Err(Error::Sqlite {
                action: "checkpoint the write-ahead log of",
                path: path.to_path_buf(),
                source: error,
            })
        }
        Err(error) if is_busy(&error) => Ok(CheckpointAttempt::Busy(error)),
        Err(error) => Err(Error::sqlite(
            "checkpoint the write-ahead log of",
            path,
            error,
        )),
    }
}

/// Run `PRAGMA wal_checkpoint(TRUNCATE)` outside any transaction, retrying
/// while `busy != 0` until `deadline` expires with [`Error::Locked`].
pub(crate) fn checkpoint_truncate(
    conn: &Connection,
    path: &Path,
    deadline: Deadline,
) -> Result<()> {
    let mut attempt = 0u32;
    loop {
        match try_checkpoint_truncate_once(conn, path)? {
            CheckpointAttempt::Done => return Ok(()),
            CheckpointAttempt::Busy(source) => {
                if !deadline.sleep_retry(attempt) {
                    return Err(Error::Locked {
                        path: path.to_path_buf(),
                        source,
                    });
                }
                attempt = attempt.saturating_add(1);
            }
        }
    }
}

/// Refuse a saved schema version past this build's migration steps before
/// the read-write connection executes any SQL or WAL recovery. The caller
/// has already opened that connection and checked `is_readonly`
/// (`Error::ReadOnly`) before calling this — opening it executed no SQL, read
/// no page and touched no sidecar — so a read-only database with a newer
/// version fails with `Error::ReadOnly` before this probe runs. A newer
/// build may have migrated it: a reader reads the version through SQLite,
/// writing nothing of its own, where letting the read-write connection read
/// would run WAL recovery. The database file is never
/// opened outside SQLite: closing such a descriptor would drop the POSIX
/// locks of every SQLite connection to it in this process.
///
/// A crash in rollback mode, the switch of a new database to WAL included,
/// leaves a journal that only a read-write connection can play back. The
/// caller's connection does that when it reads the version, before it changes
/// anything of its own.
fn refuse_newer_before_writing(
    path: &Path,
    real: &Path,
    migrations: &[Step],
    deadline: Deadline,
) -> Result<()> {
    match open_resolved(path, real, migrations, deadline) {
        Err(Error::Sqlite { source, .. }) if needs_rollback(&source) => Ok(()),
        result => result.map(drop),
    }
}

/// Put the database in WAL mode, which stays set in the file. SQLite may
/// wait for the change through the busy handler, or return a busy result
/// while another connection holds a new database; that is retried here.
/// Both end at the same deadline. A database that stays out of WAL is an
/// error.
fn switch_to_wal(conn: &Connection, path: &Path, deadline: Deadline) -> Result<()> {
    loop {
        let mode = get_pragma::<String>(conn, "journal_mode", None).and_then(|mode| {
            if mode.eq_ignore_ascii_case("wal") {
                Ok(mode)
            } else {
                get_pragma(conn, "journal_mode", Some("WAL"))
            }
        });
        match mode {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                return Err(Error::NotWal {
                    path: path.to_path_buf(),
                    mode,
                });
            }
            Err(error) if is_busy(&error) && !deadline.passed() => {
                std::thread::sleep(WAL_RETRY.min(deadline.left()));
            }
            Err(error) => return Err(Error::sqlite("switch to WAL", path, error)),
        }
    }
}
