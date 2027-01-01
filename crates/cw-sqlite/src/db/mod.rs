//! The database a project names once, and what it does.

use rusqlite::{Transaction, TransactionBehavior};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::connection::{
    Deadline, Reader, Writer, checkpoint_truncate, open_existing_writer, open_reader,
    open_snapshot, open_strict_reader, open_writer, open_writer_handle, preflight,
};
use crate::error::{Error, Result};
use crate::migration;
use crate::migration::Step;

/// How long a call waits for another connection by default.
const DEFAULT_LOCK_WAIT: Duration = Duration::from_secs(5);

/// A SQLite database at one path with one schema. Cheap to build and to
/// clone: it holds no connection, and each call opens its own.
///
/// ```no_run
/// use cw_sqlite::{Db, Step};
/// use std::time::Duration;
///
/// const MIGRATIONS: &[Step] =
///     &[Step::sql("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT) STRICT;")];
///
/// let db = Db::new("/path/to/store.db", MIGRATIONS).lock_wait(Duration::from_secs(2));
/// ```
#[derive(Clone, Debug)]
pub struct Db {
    path: PathBuf,
    migrations: &'static [Step],
    lock_wait: Duration,
    secure_delete: bool,
}

impl Db {
    /// The database at `path`, whose schema is `migrations`. Nothing is
    /// opened or created until the first call.
    ///
    /// The lock wait is 5 seconds until [`Db::lock_wait`] sets it, and
    /// `secure_delete` is off.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>, migrations: &'static [Step]) -> Self {
        Self {
            path: path.into(),
            migrations,
            lock_wait: DEFAULT_LOCK_WAIT,
            secure_delete: false,
        }
    }

    /// The database file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Run `work` in one `IMMEDIATE` write transaction on a new read-write
    /// connection: committed when `work` returns `Ok`, rolled back when it
    /// returns `Err`. Neither undoes what SQLite had already committed if
    /// the transaction ended while `work` ran.
    ///
    /// Opening runs the
    /// [writer opening checks](crate::connection#writer-opening-checks),
    /// creating a missing database `0600` and applying every pending migration
    /// step before `work` runs. This call then begins `BEGIN IMMEDIATE`,
    /// taking the write lock so `work` never meets a busy database, and
    /// rechecks the schema version again under that lock so `work` never runs
    /// against a schema a newer build migrated. Every wait in the call shares
    /// one `lock_wait` deadline (see [`Db::lock_wait`]).
    ///
    /// `work` must not run transaction control (`BEGIN`, `COMMIT`, `ROLLBACK`,
    /// or releasing its outer savepoint): the transaction is this call's. See
    /// [`Error::TransactionEnded`] for the full post-return decision table
    /// (including original vs. replacement transactions, commit failures, and
    /// previously committed effects).
    ///
    /// # Errors
    ///
    /// `work`'s own error, or an [`Error`] converted into `E`. A failing
    /// migration step yields [`Error::Locked`] for SQLite busy or locked
    /// errors, [`Error::Corrupt`] for corrupt or not-a-database errors, and
    /// [`Error::Migration`] (with the step's 1-based position) for other step
    /// errors. [`Error::TransactionEnded`] is returned with `step: None` for
    /// `work` or `step: Some(position)` for a migration step when it returns
    /// successfully in autocommit mode (see [`Error::TransactionEnded`] for
    /// all transaction-state outcomes).
    ///
    /// Opening the main database read-only yields [`Error::ReadOnly`]. The call
    /// can also fail with [`Error::Locked`] when another connection holds the
    /// database past the lock wait, [`Error::Incompatible`] when the saved
    /// schema version is past this build's migration steps, [`Error::File`]
    /// when a file is refused, or [`Error::Corrupt`], [`Error::NotWal`], or
    /// [`Error::Sqlite`] otherwise.
    pub fn write<T, E>(&self, work: impl FnOnce(&Transaction<'_>) -> Result<T, E>) -> Result<T, E>
    where
        E: From<Error>,
    {
        let mut conn = open_writer(
            &self.path,
            self.migrations,
            Deadline::after(self.lock_wait),
            self.secure_delete,
        )?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| Error::sqlite("begin a write to", &self.path, error))?;
        // A newer build may have migrated between this connection's
        // migration and its write lock; under the lock, the version is final.
        migration::refuse_newer(&tx, &self.path, self.migrations)?;
        // On `Err` the transaction is dropped, which rolls it back.
        let value = work(&tx)?;
        if tx.is_autocommit() {
            return Err(Error::TransactionEnded {
                path: self.path.clone(),
                step: None,
            }
            .into());
        }
        tx.commit()
            .map_err(|error| Error::sqlite("commit to", &self.path, error))?;
        Ok(value)
    }

    /// Open an owned, configured, migrated read-write connection.
    ///
    /// Runs the
    /// [writer opening checks](crate::connection#writer-opening-checks) —
    /// enforcing the same `cw-fs` inspection, `0600` creation when missing,
    /// newer-version refusal while opening, WAL switch, `synchronous = FULL`,
    /// `foreign_keys = ON`, `PersistWal`, optional `secure_delete`, deadline
    /// busy handler, and pending migrations as [`Db::write`] — without
    /// starting a write transaction. Unlike [`Db::write`], this call makes no
    /// later version check after opening: callers must recheck
    /// `PRAGMA user_version` under their own `BEGIN IMMEDIATE` write lock, as
    /// [`Writer`] shows.
    ///
    /// Use [`Db::write`] for a single `IMMEDIATE` transaction. Use
    /// `open_writer` when a caller owns its own transaction scope (for
    /// example, savepoints, thread-local write scopes, or post-commit
    /// [`Writer::checkpoint_truncate`]).
    ///
    /// While opening and migrating, every wait shares one call deadline of
    /// `lock_wait`. Once returned, the [`Writer`] keeps a clock-bounded busy
    /// handler that gives each subsequent lock wait up to `lock_wait`.
    ///
    /// # Errors
    ///
    /// A failing migration step yields [`Error::Locked`] for SQLite busy or
    /// locked errors, [`Error::Corrupt`] for corrupt or not-a-database errors,
    /// and [`Error::Migration`] (with the step's 1-based position) for other
    /// step errors. [`Error::TransactionEnded`] (with `step: Some(position)`)
    /// is returned when a migration step returns successfully in autocommit
    /// mode; see [`Error::TransactionEnded`] for the full post-return decision
    /// table, replacement-transaction commit failures, and previously
    /// committed effects.
    ///
    /// Opening the main database read-only yields [`Error::ReadOnly`]. Opening
    /// can also fail with [`Error::Locked`] when another connection holds the
    /// database past the lock wait, [`Error::Incompatible`] when the saved
    /// schema version is past this build's migration steps, [`Error::File`]
    /// when a file is refused, or [`Error::Corrupt`], [`Error::NotWal`], or
    /// [`Error::Sqlite`] otherwise.
    pub fn open_writer(&self) -> Result<Writer> {
        open_writer_handle(
            &self.path,
            self.migrations,
            self.lock_wait,
            self.secure_delete,
        )
    }

    /// Run `PRAGMA wal_checkpoint(TRUNCATE)` outside any transaction on an
    /// existing database, retrying while `busy != 0` until the call's
    /// `lock_wait` expires by the clock.
    ///
    /// Because writers keep the `-wal` file after the last connection closes
    /// (`SQLITE_FCNTL_PERSIST_WAL`), a project using [`Db::secure_delete`]
    /// calls this (or [`Writer::checkpoint_truncate`]) after commit to move
    /// committed pages into the main file and truncate `-wal` to zero bytes so
    /// deleted text no longer sits in older WAL frames.
    ///
    /// Does not create a missing database (fails with [`Error::Missing`]). It
    /// opens an existing writer through the
    /// [writer opening checks](crate::connection#writer-opening-checks), so it
    /// runs any pending migration steps and an existing empty file gets the
    /// whole schema. Every wait while opening, migrating, and checkpointing
    /// shares one `lock_wait` deadline (see [`Db::lock_wait`]). The checkpoint
    /// itself adds no version check, and neither does
    /// [`Writer::checkpoint_truncate`].
    ///
    /// # Errors
    ///
    /// A failing pending migration step yields [`Error::Locked`] for SQLite
    /// busy or locked errors, [`Error::Corrupt`] for corrupt or not-a-database
    /// errors, and [`Error::Migration`] (with the step's 1-based position) for
    /// other step errors, whether returned by the step or SQLite. A pending
    /// step that returns successfully in autocommit mode yields
    /// [`Error::TransactionEnded`] with the step's 1-based position
    /// (`step: Some(position)`); see [`Error::TransactionEnded`] for the full
    /// post-return decision table (including original or replacement
    /// transactions still open, replacement closed before return, commit
    /// failures, and previously committed effects).
    ///
    /// Opening the writer can also fail with [`Error::ReadOnly`] when the
    /// existing database cannot be written. The call can fail with
    /// [`Error::Missing`] when the database does not exist yet,
    /// [`Error::Locked`] when a reader or writer blocks opening, migration, or
    /// truncation past the lock wait, [`Error::Incompatible`] when the saved
    /// schema version is past this build's migration steps, [`Error::File`]
    /// when a file is refused, or [`Error::Corrupt`], [`Error::NotWal`], or
    /// [`Error::Sqlite`] otherwise.
    pub fn checkpoint_truncate(&self) -> Result<()> {
        let deadline = Deadline::after(self.lock_wait);
        let mut conn =
            open_existing_writer(&self.path, self.migrations, deadline, self.secure_delete)?;
        deadline
            .without_waiting(&mut conn, |conn| {
                checkpoint_truncate(conn, &self.path, deadline)
            })
            .map_err(|error| Error::sqlite("configure", &self.path, error))?
    }

    /// A new read-only connection. It writes no row, and blocks no writer,
    /// in this process or another, beyond SQLite's brief recovery on the
    /// first attach to an uninitialised index; it sees the last committed
    /// state, even while a write is in progress. In a directory this process
    /// can write, it shares the `-shm` index, which SQLite may rebuild, and
    /// SQLite creates a missing `-wal` or `-shm`, owner-only; in one it
    /// cannot write, it writes nothing. See
    /// [`crate::Reader::immutable`] for that case.
    ///
    /// # Errors
    ///
    /// [`Error::Missing`] when the database does not exist yet, or holds
    /// nothing yet (a first writer has created it and not yet committed its
    /// first migration step);
    /// [`Error::Locked`] when another connection holds the database past the
    /// lock wait;
    /// [`Error::Incompatible`] when the saved schema version is past this
    /// build's migration steps;
    /// [`Error::File`] when a file is refused; [`Error::Corrupt`] or
    /// [`Error::Sqlite`] otherwise.
    pub fn read(&self) -> Result<Reader> {
        open_reader(&self.path, self.migrations, Deadline::after(self.lock_wait))
    }

    /// A new read-only connection that creates and changes no file: for a
    /// command that observes and writes nothing, in a directory this process
    /// can write too. It is [`Db::read`] with the `-shm` index opened
    /// read-only (`readonly_shm=1`), as [`Db::read`] opens it in a directory
    /// this process cannot write, so SQLite creates no `-wal` or `-shm` and
    /// rebuilds no `-shm`. It writes no row, never checkpoints on close, and
    /// returns a [`Reader`] with the same snapshot, version check and
    /// `query_only` guarantees; [`Reader::immutable`] is always `false`.
    ///
    /// The cost is the case it refuses. In a writable directory a writer may
    /// exist, so the main file alone cannot be trusted (`immutable=1` is not
    /// safe), and a strict read needs both `-wal` and `-shm` to exist and the
    /// `-shm` to be usable as it is. When either file is missing, or the
    /// `-shm` needs recovery (its content does not match the log, say, and
    /// nothing can be rebuilt read-only), it fails with
    /// [`Error::WalUnavailable`], naming the database and the missing files,
    /// before it creates a file or gives a row. With a file missing it looks
    /// at the main file header and schema through an immutable SQLite open.
    /// It does not inspect every table or index page, so `WalUnavailable`
    /// does not certify data pages. Damage detected by the probe is
    /// [`Error::Corrupt`] unless a `-journal` is present (the probe is
    /// skipped), or the `-wal` is nonempty (only a file identified as not a
    /// database is corrupt). A later [`Db::read`] or
    /// [`Db::write`] of the same database creates or rebuilds the files, as
    /// it always does, and a strict read then succeeds. The crate's writers
    /// keep both files after the last connection closes
    /// (`SQLITE_FCNTL_PERSIST_WAL`), so a database this crate wrote is
    /// readable this way until another tool removes its files. If the last
    /// other connection removes them between the check for them and SQLite's
    /// open, SQLite may create them, as it does for [`Db::read`].
    ///
    /// SQLite maps a database's `-shm` once per process, so a strict
    /// [`Reader`] that opened it read-only makes it read-only for the
    /// connections of this process that open the same database while it
    /// lives: a [`Db::write`] or [`Db::open_writer`] in the same process, while
    /// that reader (or any other connection of this process to the
    /// database) is open, cannot use the index and fails with
    /// [`Error::Sqlite`], leaving the database unchanged. Once the last
    /// connection of the process to it has closed, a writer maps the index
    /// writable again. Drop the strict reader before writing, or read with
    /// [`Db::read`]. A strict reader in another process does not affect this
    /// one's writers, and a writer in another process does not affect a strict
    /// read: it reads that writer's committed rows and changes no file.
    ///
    /// The read-only index is the first mapping in a process. When a
    /// connection of this process (a [`Writer`], say) already holds the index
    /// writable, the strict reader shares that mapping, as every connection
    /// does, and may update the read marks in the `-shm` as any reader does,
    /// creating nothing; that holds only inside a process that writes the
    /// same database.
    ///
    /// # Errors
    ///
    /// [`Error::WalUnavailable`] as above, which takes about 10 seconds, outside
    /// the lock wait, when the log and its index do not match: SQLite retries on
    /// a schedule of its own, and an ordinary read or write repairs it;
    /// [`Error::Missing`] when the
    /// database does not exist yet, or holds nothing yet;
    /// [`Error::Locked`] when another connection holds the database past the
    /// lock wait;
    /// [`Error::Incompatible`] when the saved schema version is past this
    /// build's migration steps;
    /// [`Error::File`] when a file is refused; [`Error::Corrupt`] or
    /// [`Error::Sqlite`] otherwise.
    pub fn read_strict(&self) -> Result<Reader> {
        open_strict_reader(&self.path, self.migrations, Deadline::after(self.lock_wait))
    }

    /// Read one checked snapshot without creating missing WAL sidecars.
    ///
    /// With both sidecars present this uses [`Db::read_strict`] under a
    /// shared main-file lock, including its same-process index restrictions.
    /// Otherwise, for a writable, checkpointed database with no WAL bytes,
    /// briefly exclude other SQLite connections while copying the main file
    /// into memory. The read-only copy costs one database image and holds
    /// no source lock after opening. Neither route assumes an immutable file.
    ///
    /// # Errors
    ///
    /// As for [`Db::read_strict`] (including [`Error::Locked`] on contention,
    /// here also while acquiring the snapshot's locks),
    /// [`Error::RollbackJournal`] for a rollback journal,
    /// [`Error::ReadOnly`] when a sidecar is missing and this process may not
    /// write the main file, and [`Error::Sqlite`] if the image cannot be
    /// allocated. A nonempty WAL without an index returns
    /// [`Error::WalUnavailable`] rather than serving stale data.
    pub fn read_snapshot(&self) -> Result<Reader> {
        open_snapshot(&self.path, self.migrations, Deadline::after(self.lock_wait))
    }

    /// Whether the database is newer than this build, decided without
    /// creating or changing any file: a schema preflight, for a program
    /// that must refuse a newer store before it writes anything beside it,
    /// such as an audit line.
    ///
    /// `Ok` means that no reader of the database, now or after a recovery,
    /// sees a schema version this build has no step for. A database that does
    /// not exist yet, or whose file has no bytes, is `Ok`. It returns no
    /// version; a caller that needs the number opens a reader. Go on only
    /// after `Ok`: every error means the store was not shown to be
    /// compatible. The answer is a moment: it reserves nothing. The guards
    /// stay the writer's own checks: the
    /// [writer opening checks](crate::connection#writer-opening-checks),
    /// then the check under the write lock, which [`Db::write`] makes before
    /// its callback. An owned [`Writer`]'s caller makes that check itself, as
    /// the [`Writer`] documentation shows.
    ///
    /// **It cannot write.** It looks at names without opening them; it
    /// opens the main file through SQLite with `immutable=1`, so SQLite opens
    /// that one file read-only, takes no lock, and opens neither the `-wal`
    /// nor the `-shm`; and it opens the `-wal` itself, read-only. It never
    /// opens the `-shm` and never opens a SQLite connection on the log, so it
    /// answers with the `-wal`, the `-shm` or both missing, which
    /// [`Db::read_strict`] refuses, and in a directory or with files it
    /// cannot write. It takes no lock and maps no index, so it never makes a
    /// writer wait, and a writer of this process keeps its `-shm` writable.
    ///
    /// **It reads the log's frames itself,** accepting exactly what SQLite's
    /// recovery accepts. A writer appends its commit frame and syncs it
    /// before it makes it visible, so the files cannot show whether the log's
    /// last transaction is visible yet. The call works with two bounds: the
    /// lowest version a reader can see now and the highest one it can see now
    /// or after a recovery. When the highest is one this build knows, it is
    /// `Ok`; when the lowest is past this build's last step, every reader sees
    /// a newer version, [`Error::Incompatible`]; when the log's last
    /// transaction alone records a newer version, [`Error::Unsettled`]. That
    /// is usually a newer build's migration with nothing committed after it,
    /// and becomes [`Error::Incompatible`] at the next commit or checkpoint.
    ///
    /// **No stale answer.** Two looks at the files bracket the reads; when
    /// they differ, the call reads again, until the lock wait
    /// ([`Db::lock_wait`]), its one deadline, has passed. It holds nothing
    /// when it returns.
    ///
    /// # Errors
    ///
    /// [`Error::Incompatible`] when every reader sees a version past this
    /// build's last step, naming the lowest; [`Error::Unsettled`]
    /// (`Kind::Incompatible` too) when a newer version is committed to the log
    /// and may not be visible yet; [`Error::Corrupt`] when the main file is
    /// not a SQLite database or is damaged where the call reads and not
    /// completed by the log;
    /// [`Error::File`] when `cw-fs` refuses the database or its `-wal`, `-shm`
    /// or `-journal` (a link, another user's, open to group or other) or a file
    /// cannot be read; [`Error::RollbackJournal`] when a `-journal` is beside the
    /// database; [`Error::WalUnavailable`] when the `-wal` is in a log format
    /// version the crate does not know, which SQLite refuses too;
    /// [`Error::Locked`] when the files kept changing, or the walk was not
    /// finished, at the deadline (a retry can succeed); [`Error::Sqlite`]
    /// otherwise.
    pub fn preflight(&self) -> Result<()> {
        preflight(&self.path, self.migrations, Deadline::after(self.lock_wait))
    }

    /// Run `PRAGMA quick_check` on a read-only connection, for a doctor
    /// command. It reads every table and does not compare an index with its
    /// table; `PRAGMA integrity_check` through a [`Reader`] does.
    ///
    /// # Errors
    ///
    /// [`Error::CheckFailed`] with every problem it reported, or any error
    /// of [`Db::read`].
    pub fn check(&self) -> Result<()> {
        let reader = self.read()?;
        let problems = reader
            .prepare_cached("PRAGMA quick_check")
            .and_then(|mut statement| {
                statement
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()
            })
            .map_err(|error| Error::sqlite("check", &self.path, error))?;
        if problems.len() == 1 && problems.first().is_some_and(|line| line == "ok") {
            return Ok(());
        }
        Err(Error::CheckFailed {
            path: self.path.clone(),
            problems,
        })
    }

    /// How long a call waits for another connection before it fails with
    /// [`Error::Locked`], by the clock.
    ///
    /// It is one deadline for the whole call: the lock wait after the call
    /// started, by the clock (`Instant`), at most `i32::MAX` milliseconds
    /// (about 24.8 days), as `busy_timeout` capped it. It bounds the waits that
    /// go through the connection's busy handler: a lock for the version check
    /// before a write and for the writer's own version read, each migration
    /// step, any migration WAL-truncate barrier, [`Db::checkpoint_truncate`],
    /// and the write lock (`BEGIN IMMEDIATE`); the switch to WAL, whose
    /// waits are bounded by the same deadline whether SQLite waits through
    /// the busy handler (as it can when another connection holds a
    /// rollback-journal database) or returns a busy result, which the crate
    /// retries. One call can wait at several of those points, and all of
    /// them share the same deadline: a wait point reached before the
    /// deadline gets only the time left, and one reached at or after it gets
    /// no sleep, because its first handler call (or retry check) gives up at
    /// once if the lock is still held. The busy handler is the crate's own,
    /// not SQLite's `busy_timeout`, which counts its planned sleeps and never
    /// reads the clock: it reads the clock before each retry and requests a
    /// nominal short step (1, 2, 4, 8, then 16 ms, repeated) capped to the
    /// time left, so the final request can be shorter than its nominal step,
    /// and gives up without sleeping once no time is left, with
    /// [`Error::Locked`]. Only the requested sleep is capped: the thread can
    /// wake late, after the deadline. The retry that wake releases is then
    /// attempted once; if it meets the lock again, the handler (or the
    /// crate's next retry check) finds no time left and fails without
    /// another sleep, so the call can stop waiting past one lock wait after
    /// it started, by that late wake and the one following retry. Outside the
    /// deadline is SQLite's own retry for a WAL read mark (`walTryBeginRead`),
    /// which never calls the busy handler: it backs off on its own schedule
    /// and, when its retries run out, fails with `SQLITE_PROTOCOL`, reported as
    /// [`Error::WalUnavailable`] by [`Db::read_strict`] and by
    /// [`Db::read_snapshot`] when both sidecars are present, and as
    /// [`Error::Sqlite`] (not [`Error::Locked`]) by other calls. A [`Writer`]
    /// returned by
    /// [`Db::open_writer`] shares one deadline while opening and migrating,
    /// and then keeps a clock-bounded busy handler that gives each subsequent
    /// lock wait (and each [`Writer::checkpoint_truncate`] call) up to
    /// `lock_wait`.
    #[must_use]
    pub fn lock_wait(self, wait: Duration) -> Self {
        Self {
            lock_wait: wait,
            ..self
        }
    }

    /// Whether writers set `PRAGMA secure_delete = ON`, so a deleted row's
    /// content is overwritten rather than left in a free page. Off by
    /// default: it costs a write per freed page, and only a project that
    /// promises to forget text needs it. Pair it with
    /// [`Db::checkpoint_truncate`] or [`Writer::checkpoint_truncate`] (or
    /// [`Step::checkpoint_truncate_before`] during migrations) to remove
    /// older pages from the persisted `-wal` file after commit.
    #[must_use]
    pub fn secure_delete(self, on: bool) -> Self {
        Self {
            secure_delete: on,
            ..self
        }
    }
}
