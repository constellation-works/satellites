//! Renaming without replacing a name, using `error` and `sync`.

#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::sync::{parent_of, sync_parent};

/// Why [`rename_new`] did not finish, and whether the rename happened.
///
/// Not `#[non_exhaustive]`, like [`Error`]: a caller decides on each case.
#[derive(Debug, thiserror::Error)]
pub enum RenameError {
    /// Something is at the new name already. Nothing was renamed.
    #[error("refusing to rename to {}: the name is taken", path.display())]
    Occupied {
        /// The new name.
        path: PathBuf,
    },
    /// The filesystem or the platform cannot rename without the risk of
    /// replacing something. Nothing was renamed.
    #[error(
        "cannot rename to {}: a rename that never replaces is not supported here",
        path.display()
    )]
    Unsupported {
        /// The new name.
        path: PathBuf,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// The rename failed for another reason. Nothing was renamed.
    #[error(transparent)]
    NotRenamed(Error),
    /// The rename happened, but a parent directory could not be flushed, so a
    /// crash can still undo it.
    #[error("renamed, but the new name is not confirmed durable")]
    Unsynced(#[source] Error),
}

/// Rename the directory `from` to `to`, atomically, where nothing of that
/// name exists yet. It never replaces anything: not a file, not an empty
/// directory, not a symbolic link, dangling or not. The one exception is
/// macOS, where a `to` that names `from` itself is not refused: the same path
/// stays as it is, and a case-only spelling takes effect on a case-insensitive
/// volume. The parent is still synced, so a failed sync is
/// [`RenameError::Unsynced`].
///
/// The check and the rename are one system call (`renameat2` with
/// `RENAME_NOREPLACE` on Linux, `renameatx_np` with `RENAME_EXCL` on macOS),
/// so nothing can take the name in between. Where that call is not supported
/// the rename is refused; there is no fallback. Both names must be on the same
/// filesystem.
///
/// Then the directory that holds `to` is flushed, and the one that holds
/// `from` when it is another. A filesystem that cannot flush a directory at
/// all is tolerated. What is inside `from` is not flushed: do that first when
/// it has to survive a crash.
///
/// No owner or mode is judged, of `from` or of any directory above either
/// name, so a directory that others can read or write works. A link above
/// either name is followed without a check: a caller that must refuse one
/// checks first. A link at `from` is itself renamed, and so is a file.
///
/// On macOS a `to` that already names `from` itself is not refused: the same
/// path is left as it is, and on a volume that ignores case a new spelling
/// takes effect.
///
/// # Errors
///
/// - [`RenameError::Occupied`]: something was at `to` at that moment.
/// - [`RenameError::Unsupported`]: the filesystem or the platform has no such
///   rename. Every platform other than Linux and macOS is one. Linux has one
///   error, `EINVAL`, for a filesystem without it and for a name that the
///   filesystem cannot store, so the second is reported as this too.
/// - [`RenameError::NotRenamed`]: any other failure, such as a missing `from`,
///   another filesystem or a `to` inside `from`.
/// - [`RenameError::Unsynced`]: `to` is in place, and the flush failed.
pub fn rename_new(from: &Path, to: &Path) -> Result<(), RenameError> {
    rename_with(from, to, no_replace, sync_parent)
}

fn rename_with(
    from: &Path,
    to: &Path,
    rename: impl FnOnce(&Path, &Path) -> io::Result<()>,
    sync: impl Fn(&Path) -> Result<()>,
) -> Result<(), RenameError> {
    rename(from, to).map_err(|error| refused(from, to, error))?;
    sync(to).map_err(RenameError::Unsynced)?;
    if parent_of(from) != parent_of(to) {
        sync(from).map_err(RenameError::Unsynced)?;
    }
    Ok(())
}

fn refused(from: &Path, to: &Path, error: io::Error) -> RenameError {
    if error.kind() == io::ErrorKind::AlreadyExists {
        return RenameError::Occupied { path: to.into() };
    }
    if is_unsupported(&error, from, to) {
        return RenameError::Unsupported {
            path: to.into(),
            source: error,
        };
    }
    RenameError::NotRenamed(Error::io("rename", from, error))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn no_replace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn no_replace(_from: &Path, _to: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_unsupported(error: &io::Error, from: &Path, to: &Path) -> bool {
    use rustix::io::Errno;
    match Errno::from_io_error(error) {
        Some(Errno::NOSYS | Errno::NOTSUP) => true,
        // Linux has this one error for a flag that the filesystem lacks and
        // for a directory moved beneath itself. macOS has it only for the
        // second.
        Some(Errno::INVAL) => cfg!(target_os = "linux") && !is_beneath(to, from),
        Some(_) | None => false,
    }
}

/// Whether `path` would lie beneath the directory `dir`. A link at `dir` is
/// what gets renamed, so what it points to does not count.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn is_beneath(path: &Path, dir: &Path) -> bool {
    dir.symlink_metadata().is_ok_and(|found| found.is_dir())
        && match (parent_of(path).canonicalize(), dir.canonicalize()) {
            (Ok(parent), Ok(dir)) => parent.starts_with(dir),
            (Err(_), _) | (_, Err(_)) => false,
        }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn is_unsupported(error: &io::Error, _from: &Path, _to: &Path) -> bool {
    error.kind() == io::ErrorKind::Unsupported
}
