//! Prepare, publish and read complete generations of a private directory.

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod directory;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod platform;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[path = "unsupported.rs"]
mod platform;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tree;

use std::num::NonZeroUsize;
use std::path::Path;

use crate::error::{Error, Result};

/// A private copy of a live directory, available for edits before publication.
///
/// Edit the copy using its path and the usual file helpers. Hold the writer
/// lock from before staging until publication returns. The live tree must be
/// mutated only by publishing complete generations. Dropping a stage before
/// publication attempts to remove only the staged copy.
pub struct StagedDir(platform::Stage);

impl StagedDir {
    /// Path of the private sibling. It is valid for the lifetime of this stage.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.0.path()
    }

    /// Flush the staged tree, exchange it with the live directory, then flush
    /// their parent. The live name is present throughout.
    ///
    /// Use the same writer lock held when the stage was created. Once the
    /// exchange is durable, cleanup of the old tree is best effort. A process
    /// interrupted during staging or publication can leave a private sibling.
    ///
    /// # Errors
    ///
    /// [`PublishError::BeforeExchange`] leaves the live directory untouched
    /// by this stage. [`PublishError::AfterExchange`] means the exchange took
    /// effect and the last sync failed. The prior generation stays in the
    /// sibling so either tree can survive a crash. Inspect the live state
    /// under the writer lock before deciding how to proceed.
    pub fn publish(self) -> Result<(), PublishError> {
        self.0.publish()
    }
}

/// Where publication failed relative to the atomic exchange.
#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    /// This stage did not replace the live directory.
    #[error("directory exchange did not commit: {0}")]
    BeforeExchange(#[source] Error),
    /// The new tree is live, but the parent directory could not be flushed.
    #[error("directory exchange committed but its durability is unconfirmed: {0}")]
    AfterExchange(#[source] Error),
}

/// Copy an existing private directory into a unique private sibling.
///
/// The copy contains fresh file inodes with owner-only access. The caller
/// holds the writer lock and supplies a stable path. The immediate parent and
/// all entries in the tree must be owner-only. The path may be relative to a
/// stable current directory. Components that are symlinks or `..` are
/// refused. Resolve trusted system aliases such as macOS `/tmp` at the call
/// site. Use a single local filesystem with atomic exchange and directory
/// sync support.
///
/// # Errors
///
/// Returns [`Error`] when the path or tree is unsafe, an operation fails, or
/// staging is unsupported on this platform.
pub fn stage_copy(live: &Path) -> Result<StagedDir> {
    platform::stage_copy(live).map(StagedDir)
}

/// Read through one live directory generation, retrying if it was exchanged.
///
/// The callback reads via the supplied path and returns fully read data. A
/// directory descriptor prevents its inode from being reused across the
/// callback and the generation check. If a publish changed the generation,
/// the result is discarded, even when it was an error. The callback can run
/// more than once, so it must have no side effects. All writers must publish
/// with [`StagedDir::publish`] and keep the directory's parent stable.
///
/// # Errors
///
/// Returns the callback's error if its generation stayed current. A path or
/// platform error is converted from [`Error`]. When every attempt went stale,
/// the converted [`Error::Io`] carries `io::ErrorKind::WouldBlock`.
pub fn read_consistent<Value, Failure>(
    live: &Path,
    attempts: NonZeroUsize,
    read: impl FnMut(&Path) -> Result<Value, Failure>,
) -> Result<Value, Failure>
where
    Failure: From<Error>,
{
    platform::read_consistent(live, attempts, read)
}
