//! Open private directories without following path components and compare their identities.

#![expect(
    clippy::disallowed_types,
    reason = "directory descriptors pin the identity checked during exchange and reads"
)]

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags};
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};

use crate::dir::sync::parent_of;
use crate::error::{Error, Result};
use crate::inspect::check_owner_and_mode;

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

pub(super) struct LiveDirectory {
    pub(super) path: PathBuf,
    pub(super) parent: File,
    pub(super) original: File,
}

impl LiveDirectory {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let path: PathBuf = path.components().collect();
        let name = path.file_name().ok_or_else(|| {
            Error::io(
                "open live directory",
                &path,
                io::ErrorKind::InvalidInput.into(),
            )
        })?;
        let parent_path = parent_of(&path);
        let parent = open_path(parent_path)?;
        let original = open_private_at(&parent, name, &path)?;
        require_device(
            &path,
            &metadata(&path, &original)?,
            metadata(parent_path, &parent)?.dev(),
        )?;
        Ok(Self {
            path,
            parent,
            original,
        })
    }

    pub(super) fn parent_is_current(&self) -> Result<bool> {
        let path = parent_of(&self.path);
        same_directory(path, &self.parent, &open_path(path)?)
    }

    pub(super) fn is_current(&self) -> Result<bool> {
        Ok(self.parent_is_current()? && self.names(&self.path, &self.original)?)
    }

    pub(super) fn names(&self, path: &Path, expected: &File) -> Result<bool> {
        let name = path.file_name().ok_or_else(|| {
            Error::io(
                "open sibling directory",
                path,
                io::ErrorKind::InvalidInput.into(),
            )
        })?;
        same_directory(path, expected, &open_private_at(&self.parent, name, path)?)
    }
}

pub(super) fn open_private_child(parent: &File, path: &Path) -> Result<File> {
    let name = path.file_name().ok_or_else(|| {
        Error::io(
            "open child directory",
            path,
            io::ErrorKind::InvalidInput.into(),
        )
    })?;
    open_private_at(parent, name, path)
}

pub(super) fn metadata(path: &Path, handle: &File) -> Result<Metadata> {
    handle
        .metadata()
        .map_err(|error| Error::io("inspect", path, error))
}

pub(super) fn require_device(path: &Path, meta: &Metadata, device: u64) -> Result<()> {
    if meta.dev() == device {
        return Ok(());
    }
    Err(Error::io(
        "use directory tree",
        path,
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "tree crosses a filesystem boundary",
        ),
    ))
}

fn open_path(path: &Path) -> Result<File> {
    let anchor = if path.is_absolute() {
        Path::new("/")
    } else {
        Path::new(".")
    };
    let mut handle = File::from(
        fs::open(anchor, DIR_FLAGS, Mode::empty())
            .map_err(|error| Error::io("open directory", anchor, error.into()))?,
    );
    let mut entry = anchor.to_path_buf();
    for component in path.components() {
        match component {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(name) => {
                entry.push(name);
                handle = open_at(&handle, name, &entry)?;
            }
            Component::ParentDir | Component::Prefix(_) => {
                return Err(Error::io(
                    "open directory",
                    path,
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "expected a path without parent components",
                    ),
                ));
            }
        }
    }
    check_owner_and_mode(path, &metadata(path, &handle)?, "700")?;
    Ok(handle)
}

fn open_private_at(parent: &File, name: &OsStr, path: &Path) -> Result<File> {
    let handle = open_at(parent, name, path)?;
    check_owner_and_mode(path, &metadata(path, &handle)?, "700")?;
    Ok(handle)
}

fn open_at(parent: &File, name: &OsStr, path: &Path) -> Result<File> {
    fs::openat(parent, name, DIR_FLAGS, Mode::empty())
        .map(File::from)
        .map_err(|error| {
            let entry = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW);
            if entry.is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink) {
                return Error::Symlink {
                    path: path.to_path_buf(),
                };
            }
            Error::io("open directory", path, error.into())
        })
}

fn same_directory(path: &Path, first: &File, second: &File) -> Result<bool> {
    let first = metadata(path, first)?;
    let second = metadata(path, second)?;
    Ok((first.dev(), first.ino()) == (second.dev(), second.ino()))
}
