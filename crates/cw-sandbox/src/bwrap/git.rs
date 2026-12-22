//! A linked worktree's Git metadata, restored beneath the private `/tmp`.
//!
//! A worktree's `.git` is a file that points at a directory elsewhere. If
//! that directory is under the host's `/tmp`, the sandbox's own `/tmp`
//! hides it and Git stops working. The pointers are read from disk, never
//! by running Git, whose environment could redirect it. What a pointer
//! names is not otherwise verified: see the README.

#![expect(
    clippy::disallowed_types,
    reason = "the Git pointer adapter: a worktree's pointer files are Git's, readable by the \
              group or by anyone, which cw-fs's owner-only read refuses"
)]

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, AsRawFd as _};
use std::path::Path;

use super::descriptor::open;
use crate::error::{Error, Result};
use crate::fd::Source;
use crate::rule::canonical_existing;

/// The largest Git pointer file read: one path and its prefix.
const MAX_POINTER_BYTES: u64 = 8 * 1024;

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
        let text = read_pointer(&pointer).map_err(|error| unreadable(&pointer, error))?;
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
        let common_dir = match read_pointer(&common_pointer) {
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
                let source = open_git_directory(&path)?;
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

/// A pointer is a small regular file, read without following a link.
fn read_pointer(path: &Path) -> io::Result<String> {
    // Non-blocking, so opening something other than a file returns.
    let fd = open(
        path,
        libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK,
        0,
    )?;
    let file = File::from(fd);
    let invalid = |what| io::Error::new(io::ErrorKind::InvalidData, what);
    if !file.metadata()?.is_file() {
        return Err(invalid("not a regular file"));
    }
    let mut text = String::new();
    file.take(MAX_POINTER_BYTES + 1).read_to_string(&mut text)?;
    if text.len() as u64 > MAX_POINTER_BYTES {
        return Err(invalid("larger than a Git pointer"));
    }
    Ok(text)
}

/// Hold a Git directory to mount: the directory itself at this path, holding
/// a `HEAD`.
#[cfg(target_os = "linux")]
fn open_git_directory(path: &Path) -> Result<Source> {
    let source = super::descriptor::open_pinned(path)?;
    // Through the descriptor, so it is this directory that is looked at.
    let head = Path::new("/proc/self/fd")
        .join(source.as_fd().as_raw_fd().to_string())
        .join("HEAD");
    if !head.is_file() {
        return Err(Error::Git {
            path: path.to_path_buf(),
            reason: "it is not a Git directory",
        });
    }
    Ok(source)
}

/// Only Linux has a `/tmp` that Bubblewrap hides.
#[cfg(not(target_os = "linux"))]
fn open_git_directory(_path: &Path) -> Result<Source> {
    Err(Error::NotLinux {
        what: "mounting Git metadata",
    })
}

fn unreadable(path: &Path, error: io::Error) -> Error {
    Error::io("read Git metadata", path, error)
}
