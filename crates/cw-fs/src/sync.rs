//! Parent directory lookup and flushing for durable name changes, using `error` for failures.

#![cfg_attr(
    unix,
    expect(
        clippy::disallowed_types,
        reason = "the parent flush opens the directory read only to sync it"
    )
)]

#[cfg(all(test, unix))]
mod tests;

use std::path::Path;

use crate::error::{Error, Result};

/// The directory that holds `path`: `.` for a bare file name.
pub(crate) fn parent_of(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

/// Flush the directory that holds `path`.
pub(crate) fn sync_parent(path: &Path) -> Result<()> {
    let dir = parent_of(path);
    sync_dir(dir).map_err(|error| Error::io("sync directory", dir, error))
}

/// A filesystem that cannot flush a directory at all answers the flush with
/// `EINVAL` or `ENOTSUP` and has no stronger guarantee to give; the rename
/// already happened, so that is not a failed write. Any other failure is,
/// and so is any failure to open the directory.
#[cfg(unix)]
fn sync_dir(dir: &Path) -> std::io::Result<()> {
    use rustix::fs::OFlags;
    use rustix::io::Errno;
    use std::os::unix::fs::OpenOptionsExt as _;
    // `O_DIRECTORY` refuses anything else at once, so the open cannot wait on
    // a FIFO. A link to a directory is followed.
    let handle = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::DIRECTORY | OFlags::CLOEXEC).bits().cast_signed())
        .open(dir)?;
    match handle.sync_all() {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                Errno::from_io_error(&error),
                Some(Errno::INVAL | Errno::NOTSUP)
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// Windows cannot open a directory as a file to flush it, and NTFS journals
/// the rename itself.
#[cfg(not(unix))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the Unix twin can fail, and callers treat both alike"
)]
fn sync_dir(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}
