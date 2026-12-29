//! Checking entry types, ownership and permissions, using `error` for refusals.
//!
//! On Unix this crate requests no group or other permissions when creating
//! files and directories. The umask can also remove owner permissions.
//! Inspection refuses a different owner or any group or other permission bit.
//! A permissions error names the `chmod` that restores the owner-only mode.
//! These checks fail closed. Once a directory is verified
//! owner-only, no other user can swap an entry in it between a check and the
//! open that follows; a process of the same user is not a boundary. This holds
//! by owner and mode: an access control list, which the mode does not show
//! everywhere (not on macOS, for one), is not read.
//!
//! On native Windows the owner and mode checks are skipped; a symbolic link
//! is still refused.

#![expect(
    clippy::disallowed_methods,
    reason = "inspect is the metadata adapter: it stats a path without following a link, which is \
        how a link is refused"
)]

mod owner;

use std::fs::FileType;
use std::io;
use std::path::Path;

use crate::error::{EntryKind, Error, Result};

pub(crate) use owner::check_owner_and_mode;

/// Check an existing private directory; `Ok(false)` when it does not exist.
///
/// A symbolic link at `dir` is refused, not followed, even when it leads to
/// a private directory or nowhere, and however `dir` is spelled (`link/`
/// included): whoever can replace the link can point the data anywhere. A link in a component above
/// `dir` is used as given.
///
/// # Errors
///
/// [`Error::Symlink`] for a link; [`Error::ForeignOwner`] or
/// [`Error::Permissions`] when the directory is refused; [`Error::Io`] when
/// it cannot be inspected or is not a directory.
pub fn inspect_dir(dir: &Path) -> Result<bool> {
    // Without its trailing separators: `link/` makes the kernel resolve the
    // link before `lstat` could report it.
    let entry: std::path::PathBuf = dir.components().collect();
    let meta = match std::fs::symlink_metadata(&entry) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::io("inspect", dir, error)),
    };
    if meta.file_type().is_symlink() {
        return Err(Error::Symlink {
            path: dir.to_path_buf(),
        });
    }
    if !meta.is_dir() {
        return Err(Error::io(
            "inspect",
            dir,
            io::Error::new(io::ErrorKind::NotADirectory, "expected a directory"),
        ));
    }
    check_owner_and_mode(dir, &meta, "700").map(|()| true)
}

/// Check an existing private file; `Ok(false)` when it does not exist. A
/// link is refused, not followed.
///
/// # Errors
///
/// [`Error::Symlink`], [`Error::NotRegular`], [`Error::ForeignOwner`] or
/// [`Error::Permissions`] when it is refused; [`Error::Io`] when it cannot
/// be inspected.
pub fn inspect_file(path: &Path) -> Result<bool> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(Error::io("inspect", path, error)),
    };
    judge(path, meta.file_type())?;
    check_owner_and_mode(path, &meta, "600").map(|()| true)
}

/// Refuse `path` unless `file_type` is a regular file.
pub(crate) fn judge(path: &Path, file_type: FileType) -> Result<()> {
    if file_type.is_symlink() {
        return Err(Error::Symlink {
            path: path.to_path_buf(),
        });
    }
    match EntryKind::of(file_type) {
        None => Ok(()),
        Some(found) => Err(Error::NotRegular {
            path: path.to_path_buf(),
            found,
        }),
    }
}
