//! Listing a private directory.

#![expect(
    clippy::disallowed_methods,
    reason = "dir list is the directory adapter, the one place that lists a directory"
)]

use std::io;
use std::path::Path;

use crate::error::{Error, Result};
use crate::inspect::inspect_dir;

/// The names in `dir`, sorted. A directory that does not exist yet lists as
/// empty, and listing never creates it.
///
/// Finder's files (`.DS_Store` and `._*`) are left out: macOS writes them
/// into any directory a person browses, and they are never anyone's state.
/// A name that is not UTF-8 is left out too, since no caller here wrote it.
///
/// What an interrupted operation leaves is listed like any other entry: a
/// `.cw-fs-tmp-` file from a write and a `.cw-fs-stage-` directory from a
/// stage or a publication.
///
/// # Errors
///
/// [`Error::ForeignOwner`] or [`Error::Permissions`] when the directory is
/// refused; [`Error::Io`] when it cannot be read.
pub fn list(dir: &Path) -> Result<Vec<String>> {
    if !inspect_dir(dir)? {
        return Ok(Vec::new());
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // Removed since the check above found it.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io("list", dir, error)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("list", dir, error))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !is_finder_file(&name) {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

fn is_finder_file(name: &str) -> bool {
    name == ".DS_Store" || name.starts_with("._")
}
