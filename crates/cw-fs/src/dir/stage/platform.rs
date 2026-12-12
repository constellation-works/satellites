//! Directory publication on Linux and macOS and generation-checked reads.

#![expect(
    clippy::disallowed_types,
    reason = "the directory transaction pins the live, staged and parent directory handles"
)]

#[cfg(test)]
#[path = "tests/platform.rs"]
mod tests;

use rustix::fs::{RenameFlags, renameat_with};
use std::fs::{File, Permissions};
use std::io;
use std::num::NonZeroUsize;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use super::PublishError;
use super::directory::{LiveDirectory, open_private_child};
use super::tree::{Action, remove, walk};
use crate::dir::sync::parent_of;
use crate::error::{Error, Result};

enum Cleanup {
    Staged,
    Preserve,
    Prior,
}

pub(super) struct Stage {
    live: LiveDirectory,
    path: PathBuf,
    staged: File,
    cleanup: Cleanup,
}

impl Stage {
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn prepare(&self) -> Result<()> {
        if !self.live.is_current()? || !self.live.names(&self.path, &self.staged)? {
            return Err(stale(&self.live.path));
        }
        walk(&self.path, &self.staged, Action::Sync)?;
        let parent_path = parent_of(&self.live.path);
        self.live
            .parent
            .sync_all()
            .map_err(|error| Error::io("sync directory before exchange", parent_path, error))
    }

    fn exchange(&self) -> Result<()> {
        let live = self.live.path.file_name().ok_or_else(|| {
            Error::io(
                "exchange directory",
                &self.live.path,
                io::ErrorKind::InvalidInput.into(),
            )
        })?;
        let staged = self.path.file_name().ok_or_else(|| {
            Error::io(
                "exchange directory",
                &self.path,
                io::ErrorKind::InvalidInput.into(),
            )
        })?;
        renameat_with(
            &self.live.parent,
            staged,
            &self.live.parent,
            live,
            RenameFlags::EXCHANGE,
        )
        .map_err(|error| Error::io("exchange directory", &self.live.path, error.into()))
    }

    pub(super) fn publish(self) -> Result<(), PublishError> {
        self.publish_with(File::sync_all)
    }

    fn publish_with(
        mut self,
        sync_parent: impl FnOnce(&File) -> io::Result<()>,
    ) -> Result<(), PublishError> {
        self.prepare().map_err(PublishError::BeforeExchange)?;

        // Before the parent sync confirms the swap, neither name is safe to
        // clean up. Disarm cleanup before the commit point.
        self.cleanup = Cleanup::Preserve;
        if let Err(error) = self.exchange() {
            self.cleanup = Cleanup::Staged;
            return Err(PublishError::BeforeExchange(error));
        }

        sync_parent(&self.live.parent).map_err(|error| {
            PublishError::AfterExchange(Error::io(
                "sync directory after exchange",
                parent_of(&self.live.path),
                error,
            ))
        })?;
        self.cleanup = Cleanup::Prior;
        Ok(())
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let expected = match self.cleanup {
            Cleanup::Staged => &self.staged,
            Cleanup::Prior => &self.live.original,
            Cleanup::Preserve => return,
        };
        if self.live.parent_is_current().unwrap_or(false)
            && self.live.names(&self.path, expected).unwrap_or(false)
        {
            let _result = remove(&self.path, &self.live.parent, expected);
        }
    }
}

pub(super) fn stage_copy(path: &Path) -> Result<Stage> {
    let live = LiveDirectory::open(path)?;
    let parent = parent_of(&live.path);
    let temp = tempfile::Builder::new()
        .prefix(".cw-fs-stage-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(parent)
        .map_err(|error| Error::io("create staging directory in", parent, error))?;
    let staged = open_private_child(&live.parent, temp.path())?;
    let stage = Stage {
        live,
        path: temp.keep(),
        staged,
        cleanup: Cleanup::Staged,
    };
    walk(
        &stage.live.path,
        &stage.live.original,
        Action::CopyTo(&stage.path),
    )?;
    Ok(stage)
}

pub(super) fn read_consistent<Value, Failure>(
    path: &Path,
    attempts: NonZeroUsize,
    mut read: impl FnMut(&Path) -> Result<Value, Failure>,
) -> Result<Value, Failure>
where
    Failure: From<Error>,
{
    for _attempt in 0..attempts.get() {
        let live = LiveDirectory::open(path)?;
        let result = read(&live.path);
        if live.is_current()? {
            return result;
        }
    }
    Err(stale(path).into())
}

fn stale(path: &Path) -> Error {
    Error::io(
        "use directory generation",
        path,
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "the directory generation changed",
        ),
    )
}
