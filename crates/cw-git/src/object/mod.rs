//! Full object ids and typed readers for commits, trees and blob batches.

use std::fmt;

use crate::run::Execution;
use crate::{Call, Error, Git, Rev};

// Default cap on Git's `ls-tree` output for `Git::entries`.
const DEFAULT_LISTING_CAP: u64 = 1 << 20;

// Up to 64 hex digits, two spaces, "blob", a u64 size and two line feeds.
const BATCH_OVERHEAD: usize = 64 + 2 + 4 + 20 + 2;

/// A full Git object id. Git repositories use 40 or 64 hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ObjectId(String);

impl ObjectId {
    fn parse(id: &str) -> Option<Self> {
        (matches!(id.len(), 40 | 64) && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| Self(id.to_ascii_lowercase()))
    }

    /// Borrow the full hexadecimal id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One non-directory entry in a commit's tree.
///
/// [`Git::entries`] gives `path` relative to the listed directory;
/// [`Git::entry`] gives it from the root of the tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Path as stored by Git, relative to the requested directory for a
    /// listing and to the tree root for a single entry.
    pub path: Vec<u8>,
    /// The entry's kind according to the tree mode.
    pub kind: EntryKind,
    /// The blob id, or commit id for a submodule.
    pub object: ObjectId,
    /// The blob size in bytes, absent for a submodule.
    pub size: Option<u64>,
}

/// The mode of an entry in a Git tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// A regular, non-executable file.
    File,
    /// An executable file.
    Executable,
    /// A symbolic link whose target is stored in a blob.
    Link,
    /// A submodule, represented in this tree by a commit id.
    Submodule,
}

impl Git {
    /// Resolve `rev` to the full id of the commit it names.
    ///
    /// # Errors
    ///
    /// [`Error::RevUnknown`] if it names no commit, or an error running Git
    /// or reading its reply.
    pub fn commit(&self, rev: &Rev) -> Result<ObjectId, Error> {
        const CALL: &str = "rev-parse";
        let spec = Rev::new(&format!("{rev}^{{commit}}", rev = rev.as_str()))?;
        let reply = self.run(
            &Call::new(CALL)
                .flag("--verify")
                .flag("--quiet")
                .rev(&spec)
                .exits(&[0, 1]),
        )?;
        if reply.code == 1 {
            return Err(Error::RevUnknown {
                rev: rev.as_str().to_owned(),
            });
        }
        std::str::from_utf8(&reply.stdout)
            .ok()
            .and_then(|id| ObjectId::parse(id.strip_suffix('\n')?))
            .ok_or(Error::Unreadable { call: CALL })
    }

    /// List non-directory entries recursively beneath the literal `dir`
    /// at `commit`, with a 1 MiB cap on Git's listing output. An empty `dir`
    /// denotes the root. An unmatched directory returns an empty list. Use
    /// [`Git::entries_limited`] to set the cap.
    ///
    /// # Errors
    ///
    /// [`Error::NotDirectory`] if `dir` identifies a non-directory entry,
    /// [`Error::TooLarge`] if the listing passes the cap,
    /// [`Error::ObjectMissing`] if a listed blob is missing (Git reports a
    /// `BAD` size for it), [`Error::Unreadable`] for a mode or object type
    /// that is not a file, executable, link or submodule (the listing fails
    /// closed; callers map it as they need), or an error running Git or
    /// reading its reply.
    pub fn entries(&self, commit: &ObjectId, dir: &str) -> Result<Vec<Entry>, Error> {
        self.entries_limited(commit, dir, DEFAULT_LISTING_CAP)
    }

    /// [`Git::entries`] with a caller-set cap. `cap` is the largest number of
    /// bytes of Git's `ls-tree` output to accept. Each record holds a mode,
    /// an object id, a size and the path, so the cap bounds the listing and
    /// not the sizes of the blobs it names.
    ///
    /// # Errors
    ///
    /// [`Error::TooLarge`] with `limit` set to `cap` if the listing passes the
    /// cap. Every other error is the one [`Git::entries`] documents:
    /// [`Error::NotDirectory`], [`Error::ObjectMissing`] for a `BAD` size,
    /// [`Error::Unreadable`] for an unknown mode or object type, or an error
    /// running Git or reading its reply.
    pub fn entries_limited(
        &self,
        commit: &ObjectId,
        dir: &str,
        cap: u64,
    ) -> Result<Vec<Entry>, Error> {
        const CALL: &str = "ls-tree";
        let rev = Rev::new(commit.as_str())?;
        let mut call = Call::new(CALL)
            .flag("-r")
            .flag("-z")
            .flag("--long")
            .flag("--full-tree")
            .rev(&rev)
            .stdout_cap(usize::try_from(cap).unwrap_or(usize::MAX));
        let prefix = dir.trim_end_matches('/');
        if !dir.is_empty() {
            call = call.path(if prefix.is_empty() { dir } else { prefix });
        }
        let reply = match self.execute(&call, self.command(&call))? {
            Execution::Reply(reply) => reply,
            Execution::OutputLimit(_) => return Err(Error::TooLarge { limit: cap }),
        };
        if reply.stdout.is_empty() {
            return Ok(Vec::new());
        }
        let records = reply
            .stdout
            .strip_suffix(b"\0")
            .ok_or(Error::Unreadable { call: CALL })?;
        records
            .split(|byte| *byte == 0)
            .map(|record| listing_entry(record, prefix, dir))
            .collect()
    }

    /// Read the one entry at the literal `path` at `commit`, without
    /// descending into directories and without reading the blob. Trailing
    /// slashes name a directory only, so a file at `path/` is absent. An
    /// empty `path` denotes the root, which is a directory.
    ///
    /// [`Entry::path`] is the path as Git stores it, from the root of the
    /// commit's tree.
    ///
    /// # Errors
    ///
    /// [`Error::NotFile`] if `path` names a directory,
    /// [`Error::ObjectMissing`] if the entry is a file or link whose blob is
    /// missing (Git reports a `BAD` size for it), [`Error::Unreadable`] for a
    /// mode or object type that is not a file, executable, link, submodule or
    /// directory (the read fails closed; callers map it as they need), or an
    /// error running Git or reading its reply. An absent path is `Ok(None)`.
    pub fn entry(&self, commit: &ObjectId, path: &str) -> Result<Option<Entry>, Error> {
        const CALL: &str = "ls-tree";
        let prefix = path.trim_end_matches('/');
        if prefix.is_empty() {
            return Err(Error::NotFile {
                path: path.to_owned(),
            });
        }
        let rev = Rev::new(commit.as_str())?;
        let call = Call::new(CALL)
            .flag("-z")
            .flag("--long")
            .flag("--full-tree")
            .rev(&rev)
            .path(prefix);
        let reply = self.run(&call)?;
        if reply.stdout.is_empty() {
            return Ok(None);
        }
        let record = reply
            .stdout
            .strip_suffix(b"\0")
            .filter(|record| !record.contains(&0))
            .ok_or(Error::Unreadable { call: CALL })?;
        let record = split_record(record)?;
        if (record.mode, record.object_type) == ("040000", "tree") {
            return Err(Error::NotFile {
                path: path.to_owned(),
            });
        }
        if prefix.len() != path.len() {
            return Ok(None);
        }
        record.entry_named(record.name).map(Some)
    }

    /// Read the blobs in order, with one batch call. `limit` is the total
    /// number of blob bytes allowed, including any repeated blobs.
    ///
    /// # Errors
    ///
    /// [`Error::TooLarge`] when the combined size passes `limit`,
    /// [`Error::ObjectMissing`] for a missing object, [`Error::Unreadable`]
    /// for a non-blob or malformed reply, or an error running Git.
    pub fn blobs(&self, objects: &[ObjectId], limit: u64) -> Result<Vec<Vec<u8>>, Error> {
        const CALL: &str = "cat-file";
        if objects.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = Vec::new();
        for object in objects {
            input.extend_from_slice(object.as_str().as_bytes());
            input.push(b'\n');
        }
        let cap = usize::try_from(limit)
            .unwrap_or(usize::MAX)
            .saturating_add(objects.len().saturating_mul(BATCH_OVERHEAD));
        let call = Call::new(CALL).flag("--batch").stdin(input).stdout_cap(cap);
        match self.execute(&call, self.command(&call))? {
            Execution::Reply(reply) => batch_blobs(&reply.stdout, objects, limit),
            Execution::OutputLimit(prefix) => {
                // A whole header can prove TooLarge even when its body was
                // stopped at the cap. A missing or non-blob header still
                // keeps its typed error.
                batch_blobs(&prefix, objects, limit)?;
                Err(Error::OutputLimit { call: CALL })
            }
        }
    }
}

struct Record<'a> {
    name: &'a [u8],
    mode: &'a str,
    object_type: &'a str,
    id: &'a str,
    size: &'a str,
}

impl Record<'_> {
    fn entry_named(&self, name: &[u8]) -> Result<Entry, Error> {
        let unreadable = || Error::Unreadable { call: "ls-tree" };
        if name.is_empty() {
            return Err(unreadable());
        }
        let kind = match (self.mode, self.object_type) {
            ("100644" | "100664", "blob") => EntryKind::File,
            ("100755", "blob") => EntryKind::Executable,
            ("120000", "blob") => EntryKind::Link,
            ("160000", "commit") => EntryKind::Submodule,
            _ => return Err(unreadable()),
        };
        let object = ObjectId::parse(self.id).ok_or_else(unreadable)?;
        let size = match (kind, self.size) {
            (EntryKind::Submodule, "-") => None,
            (EntryKind::Submodule, _) => return Err(unreadable()),
            (EntryKind::File | EntryKind::Executable | EntryKind::Link, "BAD") => {
                return Err(Error::ObjectMissing { object });
            }
            (EntryKind::File | EntryKind::Executable | EntryKind::Link, size) => {
                Some(size.parse().map_err(|_| unreadable())?)
            }
        };
        Ok(Entry {
            path: name.to_vec(),
            kind,
            object,
            size,
        })
    }
}

fn split_record(record: &[u8]) -> Result<Record<'_>, Error> {
    let unreadable = || Error::Unreadable { call: "ls-tree" };
    let (meta, name) = split_byte(record, b'\t').ok_or_else(unreadable)?;
    let mut fields = std::str::from_utf8(meta)
        .map_err(|_| unreadable())?
        .split_ascii_whitespace();
    let (Some(mode), Some(object_type), Some(id), Some(size), None) = (
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
        fields.next(),
    ) else {
        return Err(unreadable());
    };
    Ok(Record {
        name,
        mode,
        object_type,
        id,
        size,
    })
}

fn listing_entry(record: &[u8], prefix: &str, dir: &str) -> Result<Entry, Error> {
    let unreadable = || Error::Unreadable { call: "ls-tree" };
    let record = split_record(record)?;
    let name = if prefix.is_empty() {
        record.name
    } else if record.name == prefix.as_bytes() {
        return Err(Error::NotDirectory {
            path: dir.to_owned(),
        });
    } else {
        record
            .name
            .strip_prefix(prefix.as_bytes())
            .and_then(|rest| rest.strip_prefix(b"/"))
            .ok_or_else(unreadable)?
    };
    record.entry_named(name)
}

fn batch_blobs(output: &[u8], objects: &[ObjectId], limit: u64) -> Result<Vec<Vec<u8>>, Error> {
    let unreadable = || Error::Unreadable { call: "cat-file" };
    let mut rest = output;
    let mut remaining = limit;
    let mut found = Vec::with_capacity(objects.len());
    for object in objects {
        let (header, body) = split_byte(rest, b'\n').ok_or_else(unreadable)?;
        let mut fields = std::str::from_utf8(header)
            .map_err(|_| unreadable())?
            .split(' ');
        if fields.next() != Some(object.as_str()) {
            return Err(unreadable());
        }
        let size = match (fields.next(), fields.next(), fields.next()) {
            (Some("missing"), None, None) => {
                return Err(Error::ObjectMissing {
                    object: object.clone(),
                });
            }
            (Some("blob"), Some(size), None) => size.parse::<u64>().map_err(|_| unreadable())?,
            _ => return Err(unreadable()),
        };
        remaining = remaining
            .checked_sub(size)
            .ok_or(Error::TooLarge { limit })?;
        let size = usize::try_from(size).map_err(|_| unreadable())?;
        let (bytes, suffix) = body.split_at_checked(size).ok_or_else(unreadable)?;
        rest = suffix.strip_prefix(b"\n").ok_or_else(unreadable)?;
        found.push(bytes.to_vec());
    }
    if rest.is_empty() {
        Ok(found)
    } else {
        Err(unreadable())
    }
}

fn split_byte(bytes: &[u8], separator: u8) -> Option<(&[u8], &[u8])> {
    let index = bytes.iter().position(|byte| *byte == separator)?;
    Some((&bytes[..index], &bytes[index + 1..]))
}
