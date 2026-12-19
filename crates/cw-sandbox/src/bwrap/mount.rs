//! The host's mount table, and a second path to one place in it.
//!
//! A mount works on one path. A directory the sandbox could also reach
//! through another mount of the same filesystem would stay readable there
//! after it was hidden at the first, so a clause that hides a path asks
//! this table for such an alias and refuses the plan when there is one.

#![expect(
    clippy::disallowed_methods,
    reason = "the mount table adapter: it reads the kernel's own table under /proc, which is \
              not a file cw-fs owns"
)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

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

/// A mount table.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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
    #[must_use]
    pub fn parse(text: &[u8]) -> Self {
        let entries = text
            .split(|byte| *byte == b'\n')
            .filter_map(|line| {
                let mut fields = line.split(|byte| *byte == b' ');
                let _id = fields.next()?;
                let _parent = fields.next()?;
                let device = String::from_utf8_lossy(fields.next()?).into_owned();
                let root = unescape(fields.next()?);
                let mount_point = unescape(fields.next()?);
                Some(Entry {
                    device,
                    root,
                    mount_point,
                })
            })
            .collect();
        Self { entries }
    }

    /// Another mount of `target`'s filesystem through which `target`, or
    /// part of it, is reachable at a different path.
    ///
    /// The mount that holds `target` decides its path inside the
    /// filesystem. Every other mount of that filesystem whose root is above
    /// that path shows `target` again beneath its mount point, and one
    /// whose root is inside `target` shows part of it. Each candidate is
    /// confirmed by device and inode, so a mount point that a later mount
    /// covers is not reported. Mounts beneath `target` are hidden with it.
    ///
    /// # Errors
    ///
    /// [`Error::Mask`] when `target` cannot be inspected.
    pub fn alias(&self, target: &Path) -> Result<Option<PathBuf>> {
        let Some((holder_index, holder)) = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| target.starts_with(&entry.mount_point))
            .max_by_key(|(_, entry)| entry.mount_point.components().count())
        else {
            return Ok(None);
        };
        let Ok(below_holder) = target.strip_prefix(&holder.mount_point) else {
            return Ok(None);
        };
        let inside = holder.root.join(below_holder);
        let target_identity = identity(target).ok_or_else(|| Error::Mask {
            path: target.to_path_buf(),
            reason: "it cannot be inspected for other mounts of it".to_owned(),
        })?;
        for (index, entry) in self.entries.iter().enumerate() {
            if index == holder_index
                || entry.device != holder.device
                || entry.mount_point.starts_with(target)
            {
                continue;
            }
            if let Ok(rest) = inside.strip_prefix(&entry.root) {
                let candidate = entry.mount_point.join(rest);
                if candidate != target && identity(&candidate) == Some(target_identity) {
                    return Ok(Some(candidate));
                }
            } else if let Ok(rest) = entry.root.strip_prefix(&inside) {
                let exposed = target.join(rest);
                if identity(&entry.mount_point).is_some()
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
