//! Copy and flush trees within a checked private directory.

#![expect(
    clippy::disallowed_methods,
    reason = "the directory transaction visits every entry, including names hidden from list"
)]
#![expect(
    clippy::disallowed_types,
    reason = "tree staging checks and flushes the file and directory descriptors"
)]

use rustix::fs::{self, AtFlags, Mode, OFlags};
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;

use super::directory::{metadata, open_private_child, require_device};
use crate::dir::create_private_dir;
use crate::error::{Error, Result};
use crate::file::{Access, open_regular};
use crate::inspect::check_owner_and_mode;

#[derive(Clone, Copy)]
pub(super) enum Action<'path> {
    CopyTo(&'path Path),
    Sync,
}

pub(super) fn walk(path: &Path, directory: &File, action: Action<'_>) -> Result<()> {
    visit(path, directory, metadata(path, directory)?.dev(), action)
}

pub(super) fn remove(path: &Path, parent: &File, directory: &File) -> Result<()> {
    remove_contents(path, directory, metadata(path, directory)?.dev())?;
    let name = path
        .file_name()
        .ok_or_else(|| Error::io("remove directory", path, io::ErrorKind::InvalidInput.into()))?;
    fs::unlinkat(parent, name, AtFlags::REMOVEDIR)
        .map_err(|error| Error::io("remove directory", path, error.into()))
}

fn remove_contents(path: &Path, directory: &File, device: u64) -> Result<()> {
    let entries = std::fs::read_dir(path).map_err(|error| Error::io("list", path, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("list", path, error))?;
        let child = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| Error::io("inspect", &child, error))?;
        let flags = if kind.is_dir() {
            let handle = open_private_child(directory, &child)?;
            require_device(&child, &metadata(&child, &handle)?, device)?;
            remove_contents(&child, &handle, device)?;
            AtFlags::REMOVEDIR
        } else {
            AtFlags::empty()
        };
        fs::unlinkat(directory, entry.file_name(), flags)
            .map_err(|error| Error::io("remove", &child, error.into()))?;
    }
    Ok(())
}

fn visit(path: &Path, directory: &File, device: u64, action: Action<'_>) -> Result<()> {
    let entries = std::fs::read_dir(path).map_err(|error| Error::io("list", path, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("list", path, error))?;
        let child = entry.path();
        let kind = entry
            .file_type()
            .map_err(|error| Error::io("inspect", &child, error))?;
        let target = match action {
            Action::CopyTo(destination) => Some(destination.join(entry.file_name())),
            Action::Sync => None,
        };
        if kind.is_dir() {
            let handle = open_private_child(directory, &child)?;
            require_device(&child, &metadata(&child, &handle)?, device)?;
            let action = match target.as_deref() {
                Some(target) => {
                    create_private_dir(target)?;
                    Action::CopyTo(target)
                }
                None => Action::Sync,
            };
            visit(&child, &handle, device, action)?;
        } else {
            visit_file(&child, device, target.as_deref())?;
        }
    }

    if matches!(action, Action::Sync) {
        directory
            .sync_all()
            .map_err(|error| Error::io("sync directory", path, error))?;
    }
    Ok(())
}

fn visit_file(path: &Path, device: u64, target: Option<&Path>) -> Result<()> {
    let mut file = open_regular(path, Access::Read, "read")?;
    let meta = metadata(path, &file)?;
    check_owner_and_mode(path, &meta, "600")?;
    require_device(path, &meta, device)?;
    if meta.nlink() != 1 {
        return Err(Error::io(
            "use directory tree",
            path,
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a file with one hard link",
            ),
        ));
    }
    match target {
        Some(target) => {
            let handle = fs::open(
                target,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(|error| Error::io("create", target, error.into()))?;
            let mut destination = File::from(handle);
            io::copy(&mut file, &mut destination)
                .map_err(|error| Error::io("copy", path, error))?;
        }
        None => file
            .sync_all()
            .map_err(|error| Error::io("sync file", path, error))?,
    }
    Ok(())
}
