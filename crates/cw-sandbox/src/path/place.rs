//! Whether a path is where it says it is.

use std::path::Path;

use crate::error::{Error, Result};

/// Whether `path` is its own physical path: every component that exists is
/// spelled as the filesystem spells it, none is a link, a dangling one
/// included, no component is `.`, and the missing tail holds no `..`.
///
/// A link that dangles is refused and not treated as a missing name, as
/// [`physical`](super::physical) treats it: a create through it lands at
/// the link's target.
pub(crate) fn keeps_place(path: &Path) -> Result<bool> {
    let failed = |path: &Path, source| Error::io("resolve write grant", path, source);
    // Path comparison skips a `.`, so it is looked for in the text.
    let mut components = path
        .as_os_str()
        .as_encoded_bytes()
        .split(|byte| *byte == b'/');
    if components.any(|component| component == b".") {
        return Ok(false);
    }
    match path.canonicalize() {
        Ok(canonical) => return Ok(canonical == path),
        Err(error) if is_missing(&error) => {}
        Err(error) => return Err(failed(path, error)),
    }
    let mut ancestors: Vec<&Path> = path.ancestors().collect();
    ancestors.reverse();
    let mut missing = false;
    for ancestor in ancestors {
        if missing {
            // Nothing below a missing name exists, so only its spelling can
            // differ from the physical path.
            if ancestor.file_name().is_none() {
                return Ok(false);
            }
            continue;
        }
        match ancestor.symlink_metadata() {
            Ok(metadata) if metadata.file_type().is_symlink() => return Ok(false),
            Ok(_) => match ancestor.canonicalize() {
                Ok(canonical) if canonical == ancestor => {}
                Ok(_) => return Ok(false),
                Err(error) if is_missing(&error) => missing = true,
                Err(error) => return Err(failed(ancestor, error)),
            },
            Err(error) if is_missing(&error) => missing = true,
            Err(error) => return Err(failed(ancestor, error)),
        }
    }
    Ok(true)
}

fn is_missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}
