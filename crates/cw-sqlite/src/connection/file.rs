//! The database file and its companions: the WAL-mode `-wal` and `-shm`, and
//! the `-journal` a crash in rollback mode leaves.

use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result, lost_pages};

/// The `suffix` file (`-wal`, `-shm`) beside the database at `path`.
pub(crate) fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// `path` with its directory resolved to the real one: what is inspected,
/// created and handed to SQLite, so all three name the same file.
///
/// SQLite's open refuses a symbolic link anywhere in the name it is given
/// (`SQLITE_OPEN_NOFOLLOW`), and the database itself is inspected and a link
/// there refused; a directory reached through a link above it (`/var` on
/// macOS, a data directory a person named through one) is used as given, as
/// `cw-fs` uses it. The parent directory is trusted: a process that can
/// swap it can swap the database too.
///
/// A path that is not valid UTF-8, as given or once resolved, is refused,
/// because a reader hands SQLite a `file:` URI, which is text.
#[expect(
    clippy::disallowed_methods,
    reason = "resolve canonicalizes the database directory so the path SQLite opens names the real \
        file"
)]
pub(crate) fn resolve(path: &Path) -> Result<PathBuf> {
    if path.to_str().is_none() {
        return Err(not_utf8(path));
    }
    let (Some(name), Some(parent)) = (path.file_name(), path.parent()) else {
        return Ok(path.to_path_buf());
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    match std::fs::canonicalize(parent) {
        // The resolved directory can differ from the spelling checked above.
        Ok(real) if real.to_str().is_none() => Err(not_utf8(path)),
        Ok(real) => Ok(real.join(name)),
        // No directory, so no database: the caller's inspect says so.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(source) => Err(Error::File(cw_fs::Error::Io {
            action: "resolve the directory of",
            path: path.to_path_buf(),
            source,
        })),
    }
}

/// The refusal of a path that is not valid UTF-8.
fn not_utf8(path: &Path) -> Error {
    Error::File(cw_fs::Error::Io {
        action: "open",
        path: path.to_path_buf(),
        source: io::Error::new(
            io::ErrorKind::InvalidInput,
            "the path is not valid UTF-8, which a SQLite URI requires",
        ),
    })
}

/// Refuse the database or a companion that is a link, another user's, or
/// open to a group or other permission bit; `Ok(false)` when the database
/// does not exist.
pub(crate) fn inspect(path: &Path) -> Result<bool> {
    for suffix in ["-wal", "-shm", "-journal"] {
        cw_fs::inspect_file(&sidecar(path, suffix))?;
    }
    Ok(cw_fs::inspect_file(path)?)
}

/// Inspect the database, and create it empty and `0600` when it is missing.
/// Another process creating it first is not an error: the file it made is
/// inspected like any other.
pub(crate) fn create_if_missing(path: &Path) -> Result<()> {
    if inspect(path)? {
        return Ok(());
    }
    match cw_fs::create_new(path, &[]) {
        Ok(()) => Ok(()),
        Err(cw_fs::Error::Io { source, .. }) if source.kind() == io::ErrorKind::AlreadyExists => {
            inspect(path).map(|_| ())
        }
        Err(error) => Err(error.into()),
    }
}

/// The entry at `path` by name, not following a link; `None` when absent.
#[expect(
    clippy::disallowed_methods,
    reason = "looks at a file by name, without opening it, so a link is seen as the link and \
        nothing is created or locked"
)]
pub(super) fn stat(path: &Path) -> Result<Option<Metadata>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(Error::File(cw_fs::Error::Io {
            action: "inspect",
            path: path.to_path_buf(),
            source,
        })),
    }
}

/// Whether the `-wal` beside the database at `path` exists and is not
/// empty, so it may hold committed pages the main file does not. Looked at
/// by name, without opening it.
pub(crate) fn wal_has_content(path: &Path) -> Result<bool> {
    Ok(stat(&sidecar(path, "-wal"))?.is_some_and(|meta| meta.len() > 0))
}

/// The suffixes (`-wal`, `-shm`) of the companions beside the database at
/// `path` that do not exist, by name and without opening them. A strict read
/// needs both, since SQLite would create a missing one when it opens the
/// database in a directory this process can write. `path` is the resolved
/// database path; the caller names the suffixes beside the path it was given,
/// which can spell the directory differently.
pub(crate) fn missing_sidecars(path: &Path) -> Result<Vec<&'static str>> {
    let mut missing = Vec::new();
    for suffix in ["-wal", "-shm"] {
        if stat(&sidecar(path, suffix))?.is_none() {
            missing.push(suffix);
        }
    }
    Ok(missing)
}

/// Whether the database file at `real`, the resolved `path`, holds nothing
/// yet, as a first writer's does until its switch to WAL. Looked at by name,
/// without opening it. SQLite takes a file of one byte for an empty one too.
///
/// A log with content beside such a file is [`Error::Corrupt`]: the log only
/// has content once the database has its first page, so the database lost its
/// pages, and SQLite would delete the log. The log is looked at first, so a
/// first writer at work is never taken for that.
pub(crate) fn holds_no_page(path: &Path, real: &Path) -> Result<bool> {
    let log = wal_has_content(real)?;
    let empty = stat(real)?.is_some_and(|meta| meta.len() < 2);
    if empty && log {
        return Err(Error::Corrupt {
            path: path.to_path_buf(),
            source: lost_pages(),
        });
    }
    Ok(empty)
}

/// Whether this process, with its effective credentials, may create files
/// in the database's directory. When it may not, the reader writes nothing
/// there, and when the WAL cannot be read, no writer can exist
/// there either (it would need to create the `-wal` or `-shm`), so the main
/// file is static: a copy, or a database on a read-only mount.
pub(crate) fn directory_writable(path: &Path) -> Result<bool> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        Some(_) | None => Path::new("."),
    };
    writable(dir).map_err(|source| {
        Error::File(cw_fs::Error::Io {
            action: "check whether it can write beside",
            path: path.to_path_buf(),
            source,
        })
    })
}

#[cfg(unix)]
fn writable(dir: &Path) -> io::Result<bool> {
    // The effective credentials, as SQLite opens with and as `cw-fs` checks
    // ownership with; plain `access` would ask about the real ones.
    match rustix::fs::accessat(
        rustix::fs::CWD,
        dir,
        rustix::fs::Access::WRITE_OK,
        rustix::fs::AtFlags::EACCESS,
    ) {
        Ok(()) => Ok(true),
        Err(error) if error == rustix::io::Errno::ACCESS || error == rustix::io::Errno::ROFS => {
            Ok(false)
        }
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(unix))]
#[cfg_attr(
    not(unix),
    expect(
        clippy::disallowed_methods,
        reason = "on native Windows the directory check reads the read only attribute by name"
    )
)]
fn writable(dir: &Path) -> io::Result<bool> {
    Ok(!std::fs::metadata(dir)?.permissions().readonly())
}
