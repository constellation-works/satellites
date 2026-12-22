//! Writing a whole file durably: replacing one, or creating one that must
//! not replace another.

use std::io::Write as _;
use std::path::Path;
use tempfile::{Builder, NamedTempFile};

use super::names_no_file;
use crate::error::{Error, Result};
use crate::sync::{parent_of, sync_parent};

/// How the name of a file still being written begins, so that one left by a
/// process that ended can be told apart.
const TEMPORARY_PREFIX: &str = ".cw-fs-tmp-";

/// Replace `path` with `bytes`, atomically and durably. The file is `0600`.
///
/// The bytes go to a temporary file in the same directory, which is flushed
/// and renamed over `path`; then the directory is flushed. A reader sees the
/// whole old content or the whole new content, never a mix. Once this
/// returns, a crash cannot bring the old content back only where the
/// directory flush ran and succeeded: on Linux and macOS, unless the
/// filesystem answered it with `EINVAL` or `ENOTSUP`, when it is skipped.
/// On native Windows the flush is a no-op; there it is as the volume keeps
/// the rename. A symbolic link at
/// `path` is replaced by the file; its target is never written. The
/// temporary file is removed on every failure. A process that ends during
/// the write can leave it behind, named `.cw-fs-tmp-` and a random suffix.
///
/// # Errors
///
/// [`Error::Io`] when the path has no file name, such as `/`, `..` or an
/// empty path (its source is [`std::io::ErrorKind::InvalidInput`]), or when
/// any step fails, the directory flush included (a filesystem that cannot
/// flush directories at all is tolerated). On native
/// Windows the directory flush is a no-op. An error from the directory flush
/// ("sync directory") comes after `path` already holds the new bytes.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    if path.file_name().is_none() {
        return Err(names_no_file("replace", path));
    }
    let staged = stage(path, bytes)?;
    staged
        .persist(path)
        .map_err(|error| Error::io("replace", path, error.error))?;
    sync_parent(path)
}

/// Create `path` holding `bytes`, durably and `0600`, where nothing of that
/// name exists yet. It never replaces anything, a symbolic link included.
/// A process that ends during the write can leave a `.cw-fs-tmp-` file
/// behind.
///
/// # Errors
///
/// [`Error::Io`] when the path has no file name (its source is
/// [`std::io::ErrorKind::InvalidInput`]), when the name is taken (its source
/// is [`std::io::ErrorKind::AlreadyExists`]) or when any step fails. An error
/// from the directory flush ("sync directory") comes after `path` already
/// exists.
pub fn create_new(path: &Path, bytes: &[u8]) -> Result<()> {
    if path.file_name().is_none() {
        return Err(names_no_file("create", path));
    }
    let staged = stage(path, bytes)?;
    staged
        .persist_noclobber(path)
        .map_err(|error| Error::io("create", path, error.error))?;
    sync_parent(path)
}

/// A flushed temporary file holding `bytes`, beside `path` so the rename
/// cannot cross filesystems. `tempfile` creates it `0600` and with
/// `O_EXCL`, and deletes it on drop unless it is persisted.
pub(super) fn stage(path: &Path, bytes: &[u8]) -> Result<NamedTempFile> {
    let parent = parent_of(path);
    let mut staged = Builder::new()
        .prefix(TEMPORARY_PREFIX)
        .tempfile_in(parent)
        .map_err(|error| Error::io("create a temporary file in", parent, error))?;
    staged
        .write_all(bytes)
        .and_then(|()| staged.as_file().sync_all())
        .map_err(|error| Error::io("write", staged.path().to_path_buf(), error))?;
    Ok(staged)
}
