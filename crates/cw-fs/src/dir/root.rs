//! Validate the path to a private root before operations that share it.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};
use crate::inspect::inspect_dir;

/// Resolve a private directory to an absolute path for a group of file operations.
/// Return `None` for a missing directory unless `create` requests private creation.
///
/// On Unix, check ancestors from the top down. Root or the effective user must
/// own each one, and shared writers require the sticky bit. System links such
/// as macOS's `/var` are checked through their targets. The last component must
/// pass [`inspect_dir`]. As elsewhere in this crate, processes of the same user
/// are trusted. Native Windows relies on the caller to protect ancestors.
///
/// The returned path is absolute but keeps system links, such as macOS's
/// `/var`, which [`stage_copy`](super::stage_copy) and
/// [`read_consistent`](super::read_consistent) refuse.
///
/// # Errors
///
/// Refuses parent traversal, unsafe ancestry, links at the root itself and
/// directories that fail the private mode or ownership check. Reports I/O
/// errors when inspection or creation fails.
pub fn private_root(path: &Path, create: bool) -> Result<Option<PathBuf>> {
    let root = std::path::absolute(path).map_err(|err| Error::io("resolve", path, err))?;
    if root.components().any(|part| part == Component::ParentDir) {
        return Err(Error::io(
            "resolve private root",
            path,
            io::Error::new(io::ErrorKind::InvalidInput, "parent component in root"),
        ));
    }
    #[cfg(unix)]
    if let Some(parent) = root.parent()
        && !trusted_path(parent, create, 0)?
    {
        return Ok(None);
    }
    if !inspect_dir(&root)? {
        if !create {
            return Ok(None);
        }
        super::create_private_dir(&root)?;
        if !inspect_dir(&root)? {
            return Err(Error::io(
                "verify root",
                root,
                io::ErrorKind::NotFound.into(),
            ));
        }
    }
    Ok(Some(root))
}

// A trusted owner cannot be displaced in a sticky directory. Check each
// newly created component too, before descending into it.
#[cfg(unix)]
#[expect(
    clippy::disallowed_methods,
    reason = "directory adapter inspects ancestors without following links"
)]
fn trusted_path(path: &Path, create: bool, depth: usize) -> Result<bool> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    let uid = rustix::process::geteuid().as_raw();
    let mut entry = PathBuf::new();
    for part in path.components() {
        entry.push(part);
        let meta = match std::fs::symlink_metadata(&entry) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if !create {
                    return Ok(false);
                }
                if let Err(err) = std::fs::DirBuilder::new().mode(0o700).create(&entry)
                    && err.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(Error::io("create parent", entry, err));
                }
                std::fs::symlink_metadata(&entry)
                    .map_err(|err| Error::io("inspect", &entry, err))?
            }
            Err(err) => return Err(Error::io("inspect", entry, err)),
        };
        if meta.uid() != 0 && meta.uid() != uid {
            return Err(Error::ForeignOwner {
                path: entry,
                owner: meta.uid(),
                uid,
            });
        }
        if meta.is_symlink() {
            if meta.uid() != 0 || depth >= 16 {
                return Err(Error::Symlink { path: entry });
            }
            let target =
                std::fs::read_link(&entry).map_err(|err| Error::io("read link", &entry, err))?;
            entry.pop();
            entry.push(target);
            if !trusted_path(&entry, false, depth + 1)? {
                return Err(Error::Symlink { path: entry });
            }
        } else if !meta.is_dir() || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0) {
            let reason = if meta.is_dir() {
                format!(
                    "other users can write to this directory (mode {:04o}). \
                     Use a private directory or remove shared write access with chmod go-w",
                    meta.mode() & 0o7777
                )
            } else {
                String::from("not a directory")
            };
            return Err(Error::io(
                "trust private root ancestor",
                entry,
                io::Error::new(io::ErrorKind::PermissionDenied, reason),
            ));
        }
    }
    Ok(true)
}
