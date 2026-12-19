//! A linked worktree's Git metadata, restored beneath the private `/tmp`.
//!
//! A worktree's `.git` is a file that points at a directory elsewhere. If
//! that directory is under the host's `/tmp`, the sandbox's own `/tmp`
//! hides it and Git stops working. The pointers are read from disk, never
//! by running Git, whose environment could redirect it.

#![expect(
    clippy::disallowed_methods,
    reason = "the Git pointer adapter: a worktree's pointer files are Git's, readable by the \
              group or by anyone, which cw-fs's owner-only read refuses"
)]

use std::collections::BTreeSet;
use std::os::fd::{AsFd as _, AsRawFd as _};
use std::path::Path;
use std::sync::Arc;

use super::descriptor::{Source, open, prepare};
use crate::error::{Error, Result};
use crate::rule::canonical_existing;

/// Append a read-only bind by descriptor for the Git directory, and the
/// common directory, of the worktree holding `cwd`, when either lies under
/// `/tmp`. A checkout whose `.git` is a directory needs nothing.
pub(super) fn append(out: &mut Vec<String>, cwd: &Path, sources: &mut Vec<Source>) -> Result<()> {
    for root in cwd.ancestors() {
        let pointer = root.join(".git");
        match pointer.metadata() {
            Ok(metadata) if metadata.is_dir() => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(unreadable(&pointer, error)),
        }
        let text =
            std::fs::read_to_string(&pointer).map_err(|error| unreadable(&pointer, error))?;
        let target = text
            .trim()
            .strip_prefix("gitdir:")
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .ok_or_else(|| Error::Git {
                path: pointer.clone(),
                reason: "it is not a `gitdir:` pointer",
            })?;
        let git_dir = canonical_existing(&root.join(target), "Git directory")?;
        let common_pointer = git_dir.join("commondir");
        let common_dir = match std::fs::read_to_string(&common_pointer) {
            Ok(target) if !target.trim().is_empty() => {
                canonical_existing(&git_dir.join(target.trim()), "Git common directory")?
            }
            Ok(_) => {
                return Err(Error::Git {
                    path: common_pointer,
                    reason: "the `commondir` pointer is empty",
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => git_dir.clone(),
            Err(error) => return Err(unreadable(&common_pointer, error)),
        };
        // A parent sorts before its children. The two are kept apart: the
        // common directory need not hold the worktree's own.
        for path in BTreeSet::from([git_dir, common_dir]) {
            if !path.is_dir() || path == Path::new("/tmp") {
                return Err(Error::Git {
                    path,
                    reason: "it must be a directory narrower than the host's /tmp",
                });
            }
            if path.starts_with("/tmp") {
                let destination = path.to_str().ok_or_else(|| Error::NotText {
                    what: "Git directory",
                    path: path.clone(),
                })?;
                let source =
                    open(&path, libc::O_RDONLY, 0).map_err(|error| unreadable(&path, error))?;
                let source = prepare(Arc::new(source))?;
                out.extend([
                    "--ro-bind-fd".to_owned(),
                    source.as_fd().as_raw_fd().to_string(),
                    destination.to_owned(),
                ]);
                sources.push(source);
            }
        }
        return Ok(());
    }
    Ok(())
}

fn unreadable(path: &Path, error: std::io::Error) -> Error {
    Error::io("read Git metadata", path, error)
}
