//! The path as the kernel resolves it, for a path that need not exist.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};

/// The path as the kernel resolves it, for a path that need not exist.
///
/// Components are resolved left to right. Every component that exists is
/// canonicalized, symbolic links followed, and the names that do not exist
/// yet are appended to that resolved prefix. A path that exists in full is
/// therefore its canonical path, and one whose tail is missing still lands
/// under the directory its existing ancestors physically live in, not under
/// the names they are spelled with.
///
/// A `..` is applied where the kernel would apply it: to the resolved prefix
/// when nothing is missing (so it follows a link before it climbs), and to
/// the last missing name otherwise (a directory that does not exist cannot
/// be a link, so the two cancel). No `..` is ever appended to a resolved
/// prefix. That matters wherever a spelling and a physical path differ
/// (macOS `/var` and `/tmp`, a linked home directory): a containment check
/// compares this answer against protected roots resolved the same way.
///
/// `path` should be absolute. This crate reads no working directory, so a
/// relative path is not resolved against one: its `.` and `..` are collapsed
/// by name alone and nothing is asked of the filesystem.
#[must_use]
pub fn physical(path: &Path) -> PathBuf {
    if !path.is_absolute() {
        return lexical_normalize(path);
    }
    let mut resolved = PathBuf::new();
    let mut missing: Vec<OsString> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => resolved.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if missing.pop().is_none() {
                    resolved.pop();
                }
            }
            Component::Normal(name) => {
                if missing.is_empty()
                    && let Ok(canonical) = resolved.join(name).canonicalize()
                {
                    resolved = canonical;
                } else {
                    missing.push(name.to_os_string());
                }
            }
        }
    }
    for name in missing {
        resolved.push(name);
    }
    resolved
}

/// Collapse `.` and `..` by name alone, without asking the filesystem.
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if out.parent().is_some() {
                    out.pop();
                }
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                out.push(component);
            }
        }
    }
    out
}
