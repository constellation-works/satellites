//! Removing a file durably.

#![expect(
    clippy::disallowed_methods,
    reason = "remove is the file adapter delete: it inspects the path and unlinks only a regular \
        file it has judged"
)]

use std::io;
use std::path::Path;

use super::names_no_file;
use crate::error::{Error, Result};
use crate::inspect::{check_owner_and_mode, inspect_dir, judge};
use crate::sync::{parent_of, sync_parent};

/// Remove the regular file at `path` and flush its directory, so the removal
/// survives a crash as a write would. A file that is already gone, or whose
/// directory is, satisfies the call.
///
/// Never pass a lock file: a lock file is never deleted, or a third process
/// could lock a fresh file at the same path while a second still holds the
/// old one.
///
/// # Errors
///
/// [`Error::Symlink`], [`Error::NotRegular`], [`Error::ForeignOwner`] or
/// [`Error::Permissions`] when the file or its directory is refused;
/// [`Error::Io`] for an empty path (its source is
/// [`std::io::ErrorKind::InvalidInput`]) or when a step fails. An error
/// from the directory flush ("sync directory") comes after the file is
/// already gone.
pub fn remove(path: &Path) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Err(names_no_file("remove", path));
    }
    // A path with no file name, such as `/`, has no parent to check: it is
    // judged itself, and no directory is ever removed.
    if path.file_name().is_some() && !inspect_dir(parent_of(path))? {
        return Ok(());
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io("inspect", path, error)),
    };
    judge(path, meta.file_type())?;
    check_owner_and_mode(path, &meta, "600")?;
    match std::fs::remove_file(path) {
        Ok(()) => sync_parent(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::io("remove", path, error)),
    }
}
