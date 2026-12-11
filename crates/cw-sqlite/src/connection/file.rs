//! The database file and its WAL-mode companions.

use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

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
    for suffix in ["-wal", "-shm"] {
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

/// Whether the `-wal` beside the database at `path` exists and is not
/// empty, so it may hold committed pages the main file does not. Looked at
/// by name, without opening it.
#[expect(
    clippy::disallowed_methods,
    reason = "looks at the -wal by name, without opening it, to see whether it holds committed \
        pages"
)]
pub(crate) fn wal_has_content(path: &Path) -> Result<bool> {
    let wal = sidecar(path, "-wal");
    match std::fs::symlink_metadata(&wal) {
        Ok(meta) => Ok(meta.len() > 0),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(source) => Err(Error::File(cw_fs::Error::Io {
            action: "inspect",
            path: wal,
            source,
        })),
    }
}

/// The suffixes (`-wal`, `-shm`) of the companions beside the database at
/// `path` that do not exist, by name and without opening them. A strict read
/// needs both, since SQLite would create a missing one when it opens the
/// database in a directory this process can write. `path` is the resolved
/// database path; the caller names the suffixes beside the path it was given,
/// which can spell the directory differently.
#[expect(
    clippy::disallowed_methods,
    reason = "looks at the -wal and -shm by name, without opening them, so a strict read can \
        refuse to create them"
)]
pub(crate) fn missing_sidecars(path: &Path) -> Result<Vec<&'static str>> {
    let mut missing = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let file = sidecar(path, suffix);
        match std::fs::symlink_metadata(&file) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => missing.push(suffix),
            Err(source) => {
                return Err(Error::File(cw_fs::Error::Io {
                    action: "inspect",
                    path: file,
                    source,
                }));
            }
        }
    }
    Ok(missing)
}

/// Whether the database file at `path` has no bytes, so holds nothing yet
/// (as a first writer's does until its first migration step commits). Looked
/// at by name, without opening it.
#[expect(
    clippy::disallowed_methods,
    reason = "looks at the database by name, without opening it, to see whether it holds any bytes"
)]
pub(crate) fn is_empty_file(path: &Path) -> Result<bool> {
    std::fs::symlink_metadata(path)
        .map(|meta| meta.len() == 0)
        .map_err(|source| {
            Error::File(cw_fs::Error::Io {
                action: "inspect",
                path: path.to_path_buf(),
                source,
            })
        })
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
