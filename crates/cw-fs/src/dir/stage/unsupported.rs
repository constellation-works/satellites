//! Platforms without a supported atomic directory exchange fail closed.

use std::io;
use std::num::NonZeroUsize;
use std::path::Path;

use super::PublishError;
use crate::error::{Error, Result};

pub(super) enum Stage {}

impl Stage {
    pub(super) fn path(&self) -> &Path {
        match *self {}
    }

    #[expect(
        clippy::unnecessary_wraps,
        reason = "matches the supported platform API"
    )]
    pub(super) fn publish(self) -> Result<(), PublishError> {
        match self {}
    }
}

pub(super) fn stage_copy(path: &Path) -> Result<Stage> {
    Err(unsupported(path))
}

pub(super) fn read_consistent<Value, Failure>(
    path: &Path,
    _attempts: NonZeroUsize,
    _read: impl FnMut(&Path) -> Result<Value, Failure>,
) -> Result<Value, Failure>
where
    Failure: From<Error>,
{
    Err(unsupported(path).into())
}

fn unsupported(path: &Path) -> Error {
    Error::io(
        "use directory generations",
        path,
        io::ErrorKind::Unsupported.into(),
    )
}
