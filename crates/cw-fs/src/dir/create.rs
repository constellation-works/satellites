//! Creating a private directory.

use std::path::Path;

use crate::error::{Error, Result};

/// Create `dir` and every missing parent. On Unix this requests `0700` for
/// each new directory. The umask can remove owner permissions. This function
/// leaves the resulting mode in place. To refuse links and restore `0700`
/// on new directories, see `dir::create_private_dir_no_follow` on Unix.
///
/// Existing directories keep their owner and mode, even through a link.
/// [`inspect_dir`](crate::inspect_dir) checks `dir` alone;
/// [`private_root`](super::private_root) checks the directories above it too.
///
/// The parents of what is created are not flushed, so a crash soon after can
/// lose a new directory and what was written into it.
///
/// # Errors
///
/// [`Error::Io`] when a component cannot be created.
pub fn create_private_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder
        .create(dir)
        .map_err(|error| Error::io("create directory", dir, error))
}
