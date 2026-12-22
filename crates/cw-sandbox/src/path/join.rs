//! Joining a path to what `strip_prefix` left of another.

use std::path::{Path, PathBuf};

/// `rest` below `base`. Joining an empty `rest` would end the path in a
/// slash, which names what a directory holds to a glob and cannot be
/// inspected on a file.
pub(crate) fn below(base: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(rest)
    }
}
