//! Opening a read-only connection.

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};
use std::ops::Deref;
use std::path::Path;

use super::deadline::Deadline;
use super::file::{
    directory_writable, holds_no_page, missing_sidecars, sidecar, stat, wal_has_content,
};
use super::stamp::Stamp;
use super::{inspect, resolve, set_pragma, suspect_file, user_version};
use crate::error::{Error, Result, is_no_database, is_protocol, is_wal_unreadable};
use crate::migration;
use crate::migration::Step;

/// How many times a strict read looks at files that change under it before it
/// answers that the log is not there.
const STRICT_LOOKS: u32 = 3;

/// A read-only, `query_only` connection, from [`crate::Db::read`] or the
/// strict [`crate::Db::read_strict`] or [`crate::Db::read_snapshot`].
/// It dereferences to the [`Connection`].
///
/// It holds one read transaction from the moment its schema version was
/// checked until it is dropped, so every statement through it reads the
/// same committed snapshot, the one whose version [`Reader::version`]
/// reports; a write committed meanwhile is seen by the next reader. Keep it
/// for one command's reads: while it lives, a checkpoint cannot pass its
/// snapshot. A statement that would write through it fails, and so does
/// `BEGIN`, since its transaction is already open.
///
/// The version check holds until that transaction ends. A caller that runs
/// `COMMIT` or `ROLLBACK` through it ends the snapshot: later statements
/// read whatever is committed then, perhaps a newer build's schema, while
/// [`Reader::version`] still reports the old version. Don't; open another
/// reader instead.
#[derive(Debug)]
pub struct Reader {
    conn: Connection,
    version: u32,
    immutable: bool,
}

impl Reader {
    /// The database's schema version (`PRAGMA user_version`) when it was
    /// opened. A reader never migrates, so this can be below the last step
    /// when no writer has opened the database since this build added one.
    #[must_use]
    pub fn version(&self) -> u32 {
        self.version
    }

    /// Whether the WAL could not be read and the database was opened with
    /// `immutable=1`: a copy, or a database on a read-only mount, in a
    /// directory this process cannot write, with no readable index and
    /// nothing in its `-wal`. What it reads is the main file alone, so a
    /// caller may say that the view is a copy's. A strict reader
    /// ([`crate::Db::read_strict`]) is never immutable: it is refused where
    /// an ordinary reader would be.
    #[must_use]
    pub fn immutable(&self) -> bool {
        self.immutable
    }

    /// The connection.
    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.conn
    }
}

impl Deref for Reader {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        &self.conn
    }
}

/// How a reader opens the database.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    /// Read-only, with the `-shm` index opened read-only too.
    ReadOnlyIndex,
    /// Read-only, with the `-shm` index shared, so SQLite may create it.
    SharedIndex,
    /// The main file alone, `immutable=1`.
    Immutable,
}

/// What a look at the main file alone showed.
enum MainFile {
    /// The header and schema probe ([`main_file_damage`]) found the file
    /// corrupt, and nothing beside it could make it whole: this error says so.
    /// Only the header and schema are read, and with a nonempty `-wal` only a
    /// file that is no database at all counts.
    Damaged(Error),
    /// Nothing that shows it to be damaged.
    NoneSeen,
    /// The files changed while it was read.
    Changed,
}

/// Why one attempt to open a reader failed.
enum Attempt {
    /// SQLite could not open or recover the WAL read-only.
    WalUnreadable(rusqlite::Error),
    /// Anything else.
    Failed(Error),
}

impl Attempt {
    fn into_error(self, path: &Path) -> Error {
        match self {
            Self::WalUnreadable(error) => Error::sqlite("read", path, error),
            Self::Failed(error) => error,
        }
    }
}

/// A [`Reader`] on the database at `path`, refused when it is missing, holds
/// nothing yet, or a newer build migrated it.
///
/// A first writer creates the file before its first migration step
/// commits, so until then the file exists at version 0 with nothing in it.
/// A reader that finds that, in its own snapshot, reports
/// [`Error::Missing`], as for a file that is absent: nothing has been
/// written to it. The check runs inside the reader's read transaction, so
/// it sees the same snapshot as the version check and every later read.
pub(crate) fn open(path: &Path, migrations: &[Step], deadline: Deadline) -> Result<Reader> {
    let reader = open_resolved(path, &resolve(path)?, migrations, deadline)?;
    refuse_if_empty(path, reader)
}

/// A [`Reader`] on the database at `path` that creates and changes no file,
/// from [`crate::Db::read_strict`]: [`open`]'s refusals, and
/// [`Error::WalUnavailable`] when the `-wal` or `-shm` is missing or the
/// index needs recovery.
///
/// The `-shm` is opened read-only whatever the directory (`readonly_shm=1`),
/// so SQLite creates and rebuilds nothing; a missing `-wal` it would create
/// in a directory this process can write, so both files are looked for first,
/// by name, and with one missing no reader is opened. A database whose files
/// are gone cannot be trusted by its main file alone, as a writer may exist.
/// That file is only probed for its header and schema, through SQLite with
/// `immutable=1` ([`main_file_damage`]); the probe opens no reader and returns
/// no row. [`Error::Corrupt`] is the answer when it finds the file corrupt, a
/// `-journal` suppresses the probe, and with a nonempty `-wal` only a file that
/// is no database at all is corrupt.
/// If the last other connection closes and removes the files between that look
/// and SQLite's open, SQLite may create them as an ordinary read does.
pub(crate) fn open_strict(path: &Path, migrations: &[Step], deadline: Deadline) -> Result<Reader> {
    open_strict_with_impl(path, migrations, deadline, || {})
}

#[cfg(test)]
pub(super) fn open_strict_with(
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    between_samples: impl FnMut(),
) -> Result<Reader> {
    open_strict_with_impl(path, migrations, deadline, between_samples)
}

fn open_strict_with_impl(
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    mut between_samples: impl FnMut(),
) -> Result<Reader> {
    let real = resolve(path)?;
    let mut looks = 0;
    loop {
        if !inspect(&real)? || holds_no_page(path, &real)? {
            return Err(Error::Missing {
                path: path.to_path_buf(),
            });
        }
        let missing = missing_sidecars(&real)?;
        if missing.is_empty() {
            return open_strict_resolved(path, &real, migrations, deadline);
        }
        looks += 1;
        match main_file_damage(path, &real, &mut between_samples)? {
            MainFile::Damaged(error) => return Err(error),
            MainFile::Changed if looks < STRICT_LOOKS => {}
            MainFile::Changed | MainFile::NoneSeen => {
                return Err(Error::WalUnavailable {
                    path: path.to_path_buf(),
                    missing: missing.iter().map(|suffix| sidecar(path, suffix)).collect(),
                    source: None,
                });
            }
        }
    }
}

/// [`open_strict`] on `real`, the resolved `path`, with both sidecars there.
fn open_strict_resolved(
    path: &Path,
    real: &Path,
    migrations: &[Step],
    deadline: Deadline,
) -> Result<Reader> {
    let reader =
        open_as(path, real, migrations, deadline, Open::ReadOnlyIndex).map_err(|attempt| {
            match attempt {
                Attempt::WalUnreadable(error) => Error::WalUnavailable {
                    path: path.to_path_buf(),
                    missing: Vec::new(),
                    source: Some(error),
                },
                // SQLite gave up on a log its index does not match.
                Attempt::Failed(Error::Sqlite { source, .. }) if is_protocol(&source) => {
                    Error::WalUnavailable {
                        path: path.to_path_buf(),
                        missing: Vec::new(),
                        source: Some(source),
                    }
                }
                Attempt::Failed(error) => error,
            }
        })?;
    refuse_if_empty(path, reader)
}

/// Probe the header and schema of the main file at `real`, the resolved `path`,
/// through SQLite with `immutable=1`: that file alone is opened read-only,
/// with no lock, and nothing is created. Other pages are not all inspected.
///
/// A crash can leave a main file that is whole only together with the file
/// beside it, and that is no damage. With a `-journal` there the main file is
/// not looked at, since the journal may put any page back. With content in
/// the log, only a file that is no database at all counts: a checkpoint that
/// stopped half way leaves fewer pages than the first page names, and never
/// touches what makes the file a database.
fn main_file_damage(
    path: &Path,
    real: &Path,
    between_samples: &mut impl FnMut(),
) -> Result<MainFile> {
    let look = || -> Result<[Option<Stamp>; 3]> {
        Ok([
            Stamp::of(real)?,
            Stamp::of(&sidecar(real, "-wal"))?,
            Stamp::of(&sidecar(real, "-shm"))?,
        ])
    };
    if stat(&sidecar(real, "-journal"))?.is_some() {
        return Ok(MainFile::NoneSeen);
    }
    let first = look()?;
    let logged = wal_has_content(real)?;
    let seen = main_file_alone(path, real).and_then(|conn| {
        holds_nothing(&conn).map_err(|error| Error::sqlite("read the schema of", path, error))
    });
    between_samples();
    if look()? != first || stat(&sidecar(real, "-journal"))?.is_some() {
        return Ok(MainFile::Changed);
    }
    Ok(match seen {
        Err(Error::Corrupt { path, source }) if !logged || is_no_database(&source) => {
            MainFile::Damaged(Error::Corrupt { path, source })
        }
        // A file this process may not read, say: the log is missing all the same.
        Ok(_) | Err(_) => MainFile::NoneSeen,
    })
}

/// `reader`, or [`Error::Missing`] when it is at version 0 and holds nothing,
/// in its own snapshot.
fn refuse_if_empty(path: &Path, reader: Reader) -> Result<Reader> {
    if reader.version == 0
        && holds_nothing(&reader.conn)
            .map_err(|error| Error::sqlite("read the schema of", path, error))?
    {
        return Err(Error::Missing {
            path: path.to_path_buf(),
        });
    }
    Ok(reader)
}

/// Whether the database on `conn` has no table, index, view or trigger.
fn holds_nothing(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare_cached("SELECT NOT EXISTS (SELECT 1 FROM sqlite_schema)")?
        .query_row([], |row| row.get(0))
}

/// [`open`] on `real`, the already resolved `path`.
///
/// SQLite keeps one mapping of a database's `-shm` index per process, made
/// by the first connection that opens it and shared by every later one. So
/// how a reader opens the index decides it for a writer in this process,
/// and the directory decides how:
///
/// - **Writable:** a writer may exist, here or in another process. The
///   reader shares the index, so a writer in this process finds it
///   writable whichever connection opened it first; SQLite creates a
///   missing `-wal` (empty) and `-shm`, owner-only like the database, and
///   may rebuild the `-shm`, which is its index, not database content.
///   Where it cannot share it (a `-shm` this process cannot write, which no
///   writer here could use either), the reader opens it read-only
///   (`readonly_shm=1`) instead, and SQLite may still create a missing
///   `-wal`, owner-only. The main file is never trusted alone.
/// - **Strict** ([`open_strict`]): the index is opened read-only whatever the
///   directory. A missing `-wal` or `-shm` is refused without opening a
///   reader, since SQLite would create it in a writable directory; a separate
///   immutable diagnostic open may probe the main file.
/// - **Not writable:** the reader writes nothing there. The index is
///   opened read-only; when SQLite cannot read the WAL that way (the `-shm`
///   or the `-wal` is missing), no writer can exist, so the main file is a
///   static copy. With nothing in the `-wal` it is the whole database and
///   is opened `immutable=1`, and the reader says so; with WAL content the
///   main file may lack committed pages, and the read is refused.
pub(crate) fn open_resolved(
    path: &Path,
    real: &Path,
    migrations: &[Step],
    deadline: Deadline,
) -> Result<Reader> {
    if !inspect(real)? {
        return Err(Error::Missing {
            path: path.to_path_buf(),
        });
    }
    // Before SQLite sees the files: it deletes a log beside an empty database.
    holds_no_page(path, real)?;
    let open = |how| open_as(path, real, migrations, deadline, how);
    let fail = |attempt: Attempt| attempt.into_error(path);
    if directory_writable(real)? {
        return match open(Open::SharedIndex) {
            Err(Attempt::WalUnreadable(_)) => open(Open::ReadOnlyIndex).map_err(fail),
            result => result.map_err(fail),
        };
    }
    match open(Open::ReadOnlyIndex) {
        Err(Attempt::WalUnreadable(error)) => {
            if wal_has_content(real)? {
                return Err(Error::sqlite("read the write-ahead log of", path, error));
            }
            open(Open::Immutable).map_err(fail)
        }
        result => result.map_err(fail),
    }
}

/// One attempt at a reader on `real`, the resolved `path`.
fn open_as(
    path: &Path,
    real: &Path,
    migrations: &[Step],
    deadline: Deadline,
    how: Open,
) -> Result<Reader, Attempt> {
    let immutable = how == Open::Immutable;
    // Only the main file alone has no fallback; see `open_resolved`.
    let may_fall_back = how != Open::Immutable;
    let query = match how {
        Open::ReadOnlyIndex => "?readonly_shm=1",
        Open::SharedIndex => "",
        Open::Immutable => "?immutable=1",
    };
    let uri = format!("file:{}{query}", uri_path(real));
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    );
    begin(conn, path, migrations, deadline, immutable, may_fall_back)
}

pub(super) fn from_copy(
    conn: Connection,
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
) -> Result<Reader> {
    let reader = begin(Ok(conn), path, migrations, deadline, false, false)
        .map_err(|attempt| attempt.into_error(path))?;
    refuse_if_empty(path, reader)
}

fn begin(
    conn: rusqlite::Result<Connection>,
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    immutable: bool,
    may_fall_back: bool,
) -> Result<Reader, Attempt> {
    let sqlite = |action| {
        move |error: rusqlite::Error| {
            if may_fall_back && is_wal_unreadable(&error) {
                Attempt::WalUnreadable(error)
            } else {
                Attempt::Failed(Error::sqlite(action, path, error))
            }
        }
    };
    // Opening reads no page, so its failure is never the log's.
    let mut conn = conn.map_err(|error| Attempt::Failed(Error::sqlite("open", path, error)))?;
    suspect_file(&conn).map_err(sqlite("configure"))?;
    // A reader that closes last must not try to checkpoint: that would take
    // the database's exclusive lock, and a read-only connection could not
    // write the pages anyway.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(sqlite("configure"))?;
    deadline.install(&mut conn).map_err(sqlite("configure"))?;
    set_pragma(&conn, "query_only", "ON").map_err(sqlite("configure"))?;
    // One read transaction for the reader's life: the version checked below
    // is the version of every row the caller reads.
    conn.prepare_cached("BEGIN DEFERRED")
        .and_then(|mut begin| begin.execute([]))
        .map_err(sqlite("begin a read of"))?;
    let found = user_version(&conn).map_err(sqlite("read the schema version of"))?;
    let version = migration::refuse_past(path, found, migrations).map_err(Attempt::Failed)?;
    Ok(Reader {
        conn,
        version,
        immutable,
    })
}

/// The schema version (`user_version`) in the main file at `real`, the
/// resolved `path`, alone: opened through SQLite with `immutable=1`, so it is
/// opened read-only, takes no lock, and opens neither the `-wal` nor the
/// `-shm`. For [`crate::Db::preflight`], which reads the log itself.
///
/// The file is never opened outside SQLite: closing such a descriptor would
/// drop the POSIX locks of every SQLite connection to it in this process.
pub(crate) fn main_file_version(path: &Path, real: &Path) -> Result<u32> {
    user_version(&main_file_alone(path, real)?)
        .map_err(|error| Error::sqlite("read the schema version of", path, error))
}

/// A connection on the main file at `real`, the resolved `path`, alone.
fn main_file_alone(path: &Path, real: &Path) -> Result<Connection> {
    let sqlite = |action| move |error: rusqlite::Error| Error::sqlite(action, path, error);
    let conn = Connection::open_with_flags(
        format!("file:{}?immutable=1", uri_path(real)),
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sqlite("open"))?;
    suspect_file(&conn).map_err(sqlite("configure"))?;
    set_pragma(&conn, "query_only", "ON").map_err(sqlite("configure"))?;
    Ok(conn)
}

/// `path` for a `file:` URI: `%`, `?` and `#` escaped, as SQLite requires.
fn uri_path(path: &Path) -> String {
    let mut out = String::new();
    // `resolve` refused a path that is not UTF-8, as given or resolved, so
    // nothing is lost here.
    for character in path.to_string_lossy().chars() {
        match character {
            '%' => out.push_str("%25"),
            '?' => out.push_str("%3f"),
            '#' => out.push_str("%23"),
            _ => out.push(character),
        }
    }
    out
}
