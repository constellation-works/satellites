//! Creating a write root one component at a time, at the place it resolved to.

#![expect(
    clippy::disallowed_methods,
    reason = "the write root adapter: it inspects each missing component without following it \
              and creates it owner-only, one at a time, where cw-fs creates a whole chain"
)]

use std::ffi::OsStr;
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::physical::physical;
use crate::error::{Error, Result, absolute};

/// The mode of every directory this module creates.
const PRIVATE_DIR_MODE: u32 = 0o700;

/// Create a write directory at the place [`physical`] gives it, and return
/// that place.
///
/// A rule binds to an inode, so a grant naming a directory that does not
/// exist yet has to create it. Creation walks the missing names one at a
/// time and inspects each without following it, so a link planted between a
/// caller's check and this call is refused, not followed. The created path
/// is resolved again at the end: if it does not resolve to the place that
/// was computed before anything was created, the call fails. Each directory
/// it creates is owner-only. An existing path is returned as its canonical
/// self and is never created or modified.
///
/// # Errors
///
/// [`Error::Relative`] for a relative `root`, before anything is inspected.
/// [`Error::NoAncestor`] when nothing above `root` exists, [`Error::Link`]
/// and [`Error::NotDirectory`] when a missing component turns out to be a
/// link or another kind of entry, [`Error::Moved`] when the created
/// directory resolves somewhere else, and [`Error::Io`] when a component
/// cannot be inspected, created or resolved.
pub fn create_write_root(root: &Path) -> Result<PathBuf> {
    absolute("write root", root)?;
    if let Ok(existing) = root.canonicalize() {
        return Ok(existing);
    }
    let expected = physical(root);

    let mut anchor = expected.as_path();
    let mut missing: Vec<&OsStr> = Vec::new();
    while !anchor.exists() {
        let (Some(name), Some(parent)) = (anchor.file_name(), anchor.parent()) else {
            return Err(Error::NoAncestor {
                what: "write root",
                path: root.to_path_buf(),
            });
        };
        missing.push(name);
        anchor = parent;
    }
    let mut current = anchor
        .canonicalize()
        .map_err(|error| Error::io("resolve write root ancestor", anchor, error))?;

    for name in missing.iter().rev() {
        current.push(name);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(Error::Link {
                    root: root.to_path_buf(),
                    link: current,
                });
            }
            Ok(metadata) if !metadata.is_dir() => {
                return Err(Error::NotDirectory {
                    root: root.to_path_buf(),
                    component: current,
                });
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                create_component(root, &current)?;
            }
            Err(error) => return Err(Error::io("inspect write root", current, error)),
        }
    }

    let created = current
        .canonicalize()
        .map_err(|error| Error::io("resolve write root", &current, error))?;
    if created != expected {
        return Err(Error::Moved {
            root: root.to_path_buf(),
            created,
            expected,
        });
    }
    Ok(created)
}

/// Create one missing component, tolerating a concurrent creator only when
/// what appeared is a real directory.
fn create_component(root: &Path, component: &Path) -> Result<()> {
    match create_private_dir(component) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = std::fs::symlink_metadata(component).map_err(|error| {
                Error::io("inspect concurrently created write root", component, error)
            })?;
            if metadata.file_type().is_symlink() {
                return Err(Error::Link {
                    root: root.to_path_buf(),
                    link: component.to_path_buf(),
                });
            }
            if !metadata.is_dir() {
                return Err(Error::NotDirectory {
                    root: root.to_path_buf(),
                    component: component.to_path_buf(),
                });
            }
            Ok(())
        }
        Err(error) => Err(Error::io("create write root", component, error)),
    }
}

/// Create one owner-only directory, failing with `AlreadyExists` when the
/// name is taken. The mode is set again after the create, since a default
/// ACL or a set-group-id parent can leave other bits on it. When that step
/// is refused and the directory is not owner-only, it is removed again, so
/// a failed call leaves nothing behind.
pub(crate) fn create_private_dir(path: &Path) -> io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.mode(PRIVATE_DIR_MODE);
    builder.create(path)?;
    let Err(error) = std::fs::set_permissions(path, PermissionsExt::from_mode(PRIVATE_DIR_MODE))
    else {
        return Ok(());
    };
    if private_dir_mode_reached(path) {
        return Ok(());
    }
    // Not recursive on purpose: only an empty directory is removed, so
    // anything another process placed inside is kept.
    let _removed = std::fs::remove_dir(path);
    Err(error)
}

fn private_dir_mode_reached(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| {
        metadata.is_dir() && metadata.permissions().mode() & 0o7777 == PRIVATE_DIR_MODE
    })
}
