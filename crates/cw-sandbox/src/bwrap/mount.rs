//! The host's mount table, and a second path to one place in it.
//!
//! A mount works on one path. A directory the sandbox could also reach
//! through another mount of the same filesystem would stay readable there
//! after it was hidden at the first, so a clause that hides a path asks
//! this table for such an alias, of the path and of each mount beneath it,
//! and refuses the plan when there is one.

#![expect(
    clippy::disallowed_methods,
    reason = "the mount table adapter: it reads the kernel's own table under /proc, which is \
              not a file cw-fs owns"
)]

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::path::below;

/// The mount table of the process that writes the plan: the host view its
/// read-only binds hand to the child.
const MOUNTINFO: &str = "/proc/self/mountinfo";

/// One line of a mount table, reduced to what an alias search needs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// `major:minor` of the filesystem, as the table prints it.
    device: String,
    /// The directory inside that filesystem the mount shows.
    root: PathBuf,
    /// Where it is mounted.
    mount_point: PathBuf,
}

/// A mount table: where else a path can be reached. A plan that hides a
/// path is checked against [`Self::host`], the table of the host view its
/// child gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mounts {
    entries: Vec<Entry>,
}

impl Mounts {
    /// Read this process's mount table from `/proc/self/mountinfo`.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the table cannot be read, as on a host with no
    /// `/proc`.
    pub fn host() -> Result<Self> {
        let text = std::fs::read(MOUNTINFO)
            .map_err(|error| Error::io("read the mount table", MOUNTINFO, error))?;
        Ok(Self::parse(&text))
    }

    /// Parse a table in the format of `/proc/self/mountinfo`. A line with
    /// fewer than five fields is not a mount and is left out.
    ///
    /// For a test, or for a table read some other way. The check that
    /// [`Plan::mask`](super::Plan::mask) and [`Plan::hide`](super::Plan::hide)
    /// make for another path to what they hide sees only the mounts listed
    /// here. Any table but the one the child's host view comes from, an
    /// empty one above all, switches that check off.
    #[must_use]
    pub fn parse(text: &[u8]) -> Self {
        let entries = text
            .split(|byte| *byte == b'\n')
            .filter_map(|line| {
                let mut fields = line.split(|byte| *byte == b' ');
                // No field is empty: a line of spaces is not a mount.
                let mut field = || fields.next().filter(|field| !field.is_empty());
                let _id = field()?;
                let _parent = field()?;
                let device = String::from_utf8_lossy(field()?).into_owned();
                let root = unescape(field()?);
                let mount_point = unescape(field()?);
                Some(Entry {
                    device,
                    root,
                    mount_point,
                })
            })
            .collect();
        Self { entries }
    }

    /// A path outside `target` at which the child could still reach it,
    /// part of it, or what a mount beneath it shows.
    ///
    /// The mount that holds a path decides where that path lies inside the
    /// filesystem. Every other mount of that filesystem whose root is above
    /// that place shows the path again beneath its mount point, and one
    /// whose root is inside the path shows part of it. Each candidate is
    /// confirmed by device and inode, so a mount point that a later mount
    /// covers is not reported. `target` is looked up this way, and so is
    /// each mount point beneath it, where the last mount listed is the one
    /// that shows. A path at or beneath `target` is hidden with it and is
    /// never reported. A mount point beneath `target` that cannot be
    /// inspected is skipped: what this user cannot reach there, a child
    /// running as this user cannot either.
    ///
    /// # Errors
    ///
    /// [`Error::Mask`] when `target` cannot be inspected.
    pub fn alias(&self, target: &Path) -> Result<Option<PathBuf>> {
        self.alias_within(target, target)
    }

    /// [`Self::alias`] of `target` where all of `hidden`, `target` or a
    /// directory above it, is hidden: only a path outside `hidden` counts.
    pub(super) fn alias_within(&self, target: &Path, hidden: &Path) -> Result<Option<PathBuf>> {
        if let Some(alias) = self.alias_outside(target, hidden)? {
            return Ok(Some(alias));
        }
        let beneath: BTreeSet<&Path> = self
            .entries
            .iter()
            .map(|entry| entry.mount_point.as_path())
            .filter(|point| *point != target && point.starts_with(target))
            .collect();
        for point in beneath {
            if identity(point).is_none() {
                continue;
            }
            if let Some(alias) = self.alias_outside(point, hidden)? {
                return Ok(Some(alias));
            }
        }
        Ok(None)
    }

    /// A path not at or beneath `hidden` that shows `path`, or part of it,
    /// through another mount.
    fn alias_outside(&self, path: &Path, hidden: &Path) -> Result<Option<PathBuf>> {
        let Some((holder_index, holder)) = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| path.starts_with(&entry.mount_point))
            .max_by_key(|(_, entry)| entry.mount_point.components().count())
        else {
            return Ok(None);
        };
        let Ok(below_holder) = path.strip_prefix(&holder.mount_point) else {
            return Ok(None);
        };
        let inside = below(&holder.root, below_holder);
        let path_identity = identity(path).ok_or_else(|| Error::Mask {
            path: path.to_path_buf(),
            reason: "it cannot be inspected for other mounts of it".to_owned(),
        })?;
        for (index, entry) in self.entries.iter().enumerate() {
            if index == holder_index || entry.device != holder.device {
                continue;
            }
            if let Ok(rest) = inside.strip_prefix(&entry.root) {
                let candidate = below(&entry.mount_point, rest);
                if !candidate.starts_with(hidden) && identity(&candidate) == Some(path_identity) {
                    return Ok(Some(candidate));
                }
            } else if let Ok(rest) = entry.root.strip_prefix(&inside) {
                let exposed = below(path, rest);
                if !entry.mount_point.starts_with(hidden)
                    && identity(&entry.mount_point).is_some()
                    && identity(&entry.mount_point) == identity(&exposed)
                {
                    return Ok(Some(entry.mount_point.clone()));
                }
            }
        }
        Ok(None)
    }
}

/// A mount table writes a space, a tab, a newline and a backslash as a
/// backslash and three octal digits.
fn unescape(field: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(field.len());
    let mut index = 0;
    while index < field.len() {
        if field[index] == b'\\'
            && let Some(digits) = field.get(index + 1..index + 4)
            && digits.iter().all(|digit| (b'0'..=b'7').contains(digit))
        {
            let value = digits
                .iter()
                .fold(0_u32, |value, digit| value * 8 + u32::from(digit - b'0'));
            if let Ok(byte) = u8::try_from(value) {
                out.push(byte);
                index += 4;
                continue;
            }
        }
        out.push(field[index]);
        index += 1;
    }
    PathBuf::from(OsString::from_vec(out))
}

fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;

    path.metadata()
        .ok()
        .map(|metadata| (metadata.dev(), metadata.ino()))
}
