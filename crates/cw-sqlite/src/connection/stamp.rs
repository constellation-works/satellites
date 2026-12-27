//! What tells whether a file is still the one that was looked at.

use std::fs::Metadata;
use std::path::Path;
use std::time::SystemTime;

use super::file::stat;
use crate::error::Result;

/// A file's identity, size and modification time.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Stamp {
    id: FileId,
    pub(super) len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    /// The stamp of the file at `path`, by name and without opening it, or
    /// `None` when there is none.
    pub(super) fn of(path: &Path) -> Result<Option<Self>> {
        Ok(stat(path)?.map(|meta| Self {
            id: FileId::of(&meta),
            len: meta.len(),
            modified: meta.modified().ok(),
        }))
    }
}

/// What names one file: device and inode on Unix, its creation time where there is no inode.
#[cfg(unix)]
type FileKey = (u64, u64);

/// What names one file: device and inode on Unix, its creation time where there is no inode.
#[cfg(not(unix))]
type FileKey = Option<SystemTime>;

/// Which file a name led to.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileId(FileKey);

impl FileId {
    #[cfg(unix)]
    pub(super) fn of(meta: &Metadata) -> Self {
        use std::os::unix::fs::MetadataExt as _;
        Self((meta.dev(), meta.ino()))
    }

    #[cfg(not(unix))]
    pub(super) fn of(meta: &Metadata) -> Self {
        Self(meta.created().ok())
    }
}
