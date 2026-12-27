//! The schema preflight, [`crate::Db::preflight`]: whether any reader, now or
//! after a recovery, sees a schema version this build has no step for,
//! decided through read-only descriptors alone.
//!
//! It does three kinds of thing, none of which can create or change a file:
//! it looks at names without opening them; it reads the main file's version
//! through SQLite with `immutable=1` ([`super::reader::main_file_version`]);
//! and it opens the `-wal` itself, read-only, and walks its frames
//! ([`super::wal`]). It never opens the `-shm` and never opens a SQLite
//! connection on the log, the two ways a reader can write. It takes no lock,
//! so it never makes a writer wait.
//!
//! The walk cannot see whether the log's final transaction is visible to
//! readers yet, so the call works with two bounds: the lowest version a
//! reader can see now (the higher of the main file's version and the last
//! committed first-page copy before the final transaction), and the highest
//! it can see now or after a recovery (the last committed first-page copy in
//! the log, or the low bound when there is none). When the main file is
//! half-copied and completed by the log, it contributes nothing to the low
//! bound, and the bounds come from the log alone.
//!
//! Two looks bracket the reads: the `-journal` by name, the main file's
//! identity, size and modification time, and the `-wal`'s identity and header
//! bytes. The bounds stand when the looks agree and the main file's version
//! is not above the high bound; otherwise the call looks again, until the
//! deadline.

#![expect(
    clippy::disallowed_types,
    reason = "the preflight opens the -wal itself, read-only and without following a link, to walk \
        its frames; SQLite holds no lock on that file, so closing the descriptor drops none"
)]

use std::fs::{File, Metadata};
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::time::SystemTime;

use super::deadline::Deadline;
use super::file::{holds_no_page, sidecar, stat};
use super::reader::main_file_version;
use super::wal::{self, HEADER_LEN, Header, Versions};
use super::{inspect, resolve};
use crate::error::{Error, Result, is_no_database, preflight_busy, unknown_wal_version};
use crate::migration::Step;

/// How many bytes the walk reads from the log at a time: its fixed buffer.
const READ_BUFFER: usize = 64 * 1024;

/// What one bracketed read showed.
enum Seen {
    /// The two looks agreed: the call's answer.
    Settled(Result<()>),
    /// The files changed while they were read: look again.
    Changed,
}

/// What a walk of the log found.
enum Walked {
    /// The versions its committed frames record (none for no log).
    Frames(Versions),
    /// The log is in a format version this build does not know.
    UnknownVersion(u32),
    /// The deadline passed before the walk finished.
    OutOfTime,
}

/// One look at the files beside the database. Two that agree bracket a read
/// that saw one state of them.
#[derive(Debug, PartialEq, Eq)]
struct Look {
    /// Whether a `-journal` is there.
    journal: bool,
    /// The main file.
    main: Option<Stamp>,
    /// The `-wal`: its identity and the header bytes it starts with.
    wal: Option<(FileId, Vec<u8>)>,
    /// The format version of a `-wal` whose valid header this build does
    /// not know.
    unknown_version: Option<u32>,
}

/// A file's identity, size and modification time.
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    id: FileId,
    len: u64,
    modified: Option<SystemTime>,
}

/// The open `-wal` of a look, positioned past its header, with the chain its
/// header starts (`None` when it holds no frames).
type OpenLog = (Option<wal::Chain>, File);

/// What names one file: device and inode on Unix, its creation time where there is no inode.
#[cfg(unix)]
type FileKey = (u64, u64);

/// What names one file: device and inode on Unix, its creation time where there is no inode.
#[cfg(not(unix))]
type FileKey = Option<SystemTime>;

/// Which file a name led to.
#[derive(Debug, PartialEq, Eq)]
struct FileId(FileKey);

impl FileId {
    #[cfg(unix)]
    fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;
        Self((meta.dev(), meta.ino()))
    }

    #[cfg(not(unix))]
    fn of(meta: &Metadata) -> Self {
        Self(meta.created().ok())
    }
}

/// [`crate::Db::preflight`] for the database at `path` with `migrations`.
pub(crate) fn preflight(path: &Path, migrations: &[Step], deadline: Deadline) -> Result<()> {
    let supported = u32::try_from(migrations.len()).unwrap_or(u32::MAX);
    let real = resolve(path)?;
    let mut attempt = 0u32;
    loop {
        if let Seen::Settled(result) = once(path, &real, supported, deadline)? {
            return result;
        }
        if !deadline.sleep_retry(attempt) {
            return Err(locked(path));
        }
        attempt = attempt.saturating_add(1);
    }
}

/// One bracketed read of the database at `real`, the resolved `path`.
fn once(path: &Path, real: &Path, supported: u32, deadline: Deadline) -> Result<Seen> {
    // A link, another user's file or one open to others is refused, by name.
    if !inspect(real)? {
        // No database: a reader sees nothing, and a writer creates it.
        return Ok(Seen::Settled(Ok(())));
    }
    holds_no_page(path, real)?;
    let (first, log) = look(real)?;
    if first.journal {
        return Ok(Seen::Settled(Err(Error::NotWal {
            path: path.to_path_buf(),
            mode: String::from("rollback, with a -journal beside it"),
        })));
    }
    let empty = first.main.as_ref().is_none_or(|main| main.len == 0);
    let main = if empty {
        None
    } else {
        Some(main_file_version(path, real))
    };
    let walked = match (empty, log) {
        (false, Some((chain, file))) => walk(real, chain, file, deadline)?,
        (_, Some((_, file))) => {
            drop(file);
            Walked::Frames(Versions::default())
        }
        (_, None) => first
            .unknown_version
            .map_or(Walked::Frames(Versions::default()), Walked::UnknownVersion),
    };
    if let Walked::OutOfTime = walked {
        return Err(locked(path));
    }
    let (second, _) = look(real)?;
    if first != second {
        return Ok(Seen::Changed);
    }
    let Some(main) = main else {
        // No bytes in the main file, at both looks: nothing to read.
        return Ok(Seen::Settled(Ok(())));
    };
    let main = match main {
        Ok(version) => version,
        Err(error) if completed_by_the_log(&error, &walked) => 0,
        Err(error) => return Ok(Seen::Settled(Err(error))),
    };
    let versions = match walked {
        Walked::Frames(versions) => versions,
        Walked::UnknownVersion(version) => {
            return Ok(Seen::Settled(Err(Error::WalUnavailable {
                path: path.to_path_buf(),
                missing: Vec::new(),
                source: Some(unknown_wal_version(version)),
            })));
        }
        Walked::OutOfTime => return Err(locked(path)),
    };
    // The main file holds only pages a checkpoint copied from the log, so it
    // is never above the log's last first page; when it is, the files moved
    // between the reads.
    if versions.last.is_some_and(|last| main > last) {
        return Ok(Seen::Changed);
    }
    Ok(Seen::Settled(decide(path, main, versions, supported)))
}

/// Whether the main file is only half copied: a process that stopped inside a
/// checkpoint leaves a first page that names pages the file does not have yet,
/// and SQLite, asked about that file alone, calls it damaged. The log still
/// holds every page, the first one included, so the versions in it decide, and
/// the main file adds nothing to the low bound. No checkpoint makes a file
/// that is no database.
fn completed_by_the_log(error: &Error, walked: &Walked) -> bool {
    matches!(error, Error::Corrupt { source, .. } if !is_no_database(source))
        && matches!(walked, Walked::Frames(versions) if versions.last.is_some())
}

/// The answer from the main file's version and the log's versions.
fn decide(path: &Path, main: u32, versions: Versions, supported: u32) -> Result<()> {
    let low = main.max(versions.before_final.unwrap_or(0));
    let high = versions.last.unwrap_or(low);
    if low > supported {
        return Err(Error::Incompatible {
            path: path.to_path_buf(),
            found: low,
            supported,
        });
    }
    if high > supported {
        return Err(Error::Unsettled {
            path: path.to_path_buf(),
            low,
            high,
            supported,
        });
    }
    Ok(())
}

/// Walk the log `file`, positioned past its header, whose header said
/// `chain`.
fn walk(real: &Path, chain: Option<wal::Chain>, file: File, deadline: Deadline) -> Result<Walked> {
    let Some(chain) = chain else {
        return Ok(Walked::Frames(Versions::default()));
    };
    let mut log = BufReader::with_capacity(READ_BUFFER, file);
    match wal::walk(chain, &mut log, deadline) {
        Ok(Some(versions)) => Ok(Walked::Frames(versions)),
        Ok(None) => Ok(Walked::OutOfTime),
        Err(source) => Err(Error::File(cw_fs::Error::Io {
            action: "read",
            path: sidecar(real, "-wal"),
            source,
        })),
    }
}

/// The refusal once the files kept changing past the deadline.
fn locked(path: &Path) -> Error {
    Error::Locked {
        path: path.to_path_buf(),
        source: preflight_busy(),
    }
}

/// Look at the files beside the database at `real`, and keep the `-wal` open
/// for the walk.
fn look(real: &Path) -> Result<(Look, Option<OpenLog>)> {
    let journal = stat(&sidecar(real, "-journal"))?.is_some();
    let main = stat(real)?.map(|meta| Stamp {
        id: FileId::of(&meta),
        len: meta.len(),
        modified: meta.modified().ok(),
    });
    let wal_path = sidecar(real, "-wal");
    let Some((mut file, id)) = open_log(&wal_path)? else {
        return Ok((
            Look {
                journal,
                main,
                wal: None,
                unknown_version: None,
            },
            None,
        ));
    };
    let header = read_header(&mut file).map_err(|source| {
        Error::File(cw_fs::Error::Io {
            action: "read",
            path: wal_path.clone(),
            source,
        })
    })?;
    let (chain, unknown_version) = match wal::header(&header) {
        Header::NoFrames => (None, None),
        Header::UnknownVersion(version) => (None, Some(version)),
        Header::Valid(chain) => (Some(chain), None),
    };
    let log = unknown_version.is_none().then_some((chain, file));
    Ok((
        Look {
            journal,
            main,
            wal: Some((id, header)),
            unknown_version,
        },
        log,
    ))
}

/// The first [`HEADER_LEN`] bytes of the log, or fewer when it is shorter.
fn read_header(file: &mut File) -> io::Result<Vec<u8>> {
    let mut header = Vec::with_capacity(HEADER_LEN);
    file.by_ref()
        .take(u64::try_from(HEADER_LEN).unwrap_or(32))
        .read_to_end(&mut header)?;
    Ok(header)
}

/// The `-wal` at `path`, opened read-only without following a link, and its
/// identity; `None` when it does not exist.
fn open_log(path: &Path) -> Result<Option<(File, FileId)>> {
    let io_error = |source| {
        Error::File(cw_fs::Error::Io {
            action: "open",
            path: path.to_path_buf(),
            source,
        })
    };
    let file = match open_read_only(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(error)),
    };
    let meta = file.metadata().map_err(io_error)?;
    if !meta.is_file() {
        return Err(io_error(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the write-ahead log is not a regular file",
        )));
    }
    Ok(Some((file, FileId::of(&meta))))
}

/// Open `path` read-only, refusing a link and never blocking on a FIFO.
#[cfg(unix)]
fn open_read_only(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    Ok(File::from(fd))
}

/// Open `path` read-only. `inspect` refused a link by name first.
#[cfg(not(unix))]
fn open_read_only(path: &Path) -> io::Result<File> {
    File::open(path)
}
