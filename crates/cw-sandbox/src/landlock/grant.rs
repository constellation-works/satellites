//! Compiled Landlock path grants: what a rule lets the child do with one path.

use std::path::{Path, PathBuf};

use crate::path::physical;

/// What a compiled grant lets the child do with one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Grant {
    /// Read, execute, and relocate anything beneath a directory.
    ReadTree,
    /// List a directory without reading the files directly inside it.
    ///
    /// Applied to a directory that holds a denied path: its allowed children
    /// are granted one by one, so the denied one keeps no readable ancestor
    /// while the rest of the tree stays usable.
    ListOnly,
    /// Read and execute one file.
    ReadFile,
    /// Read, execute, and modify anything beneath a directory: create,
    /// remove, rename, truncate, write. Like every grant with a write right,
    /// it needs a scope that confines writes: `Ruleset::new` refuses it
    /// under any other.
    WriteTree,
    /// Read, write, and truncate one existing file.
    WriteFile,
    /// Modify anything beneath a directory, with no read right.
    ///
    /// A [`Self::WriteTree`] on a directory also makes everything beneath it
    /// readable. Where that directory is at or above a read restriction, the
    /// overlapping rules carry this grant instead, so the restricted subtree
    /// stays writable and is not readable. Landlock cannot take the write
    /// rights back from a descendant once an ancestor has them.
    WriteOnlyTree,
    /// Write and truncate one existing file, with no read right.
    WriteOnlyFile,
}

/// One compiled Landlock rule: a path and what the child may do beneath it.
///
/// Comparing two grants includes whether each was found by walking a
/// directory, so two with the same path and rights can differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathGrant {
    /// The path the rule binds to. It must be canonical: a rule binds an
    /// inode, and [`grants_read`] compares physical paths.
    pub path: PathBuf,
    /// What the child may do with it.
    pub grant: Grant,
    /// Whether a path that vanished after it was found may be skipped when
    /// the ruleset is opened. Only a path found by walking a granted
    /// directory carries this: another owner may remove it between the walk
    /// and the open, and its absence grants nothing. A path a caller names
    /// itself never carries it, so a missing named target is refused when
    /// the ruleset is opened.
    pub(super) allow_vanished: bool,
}

impl PathGrant {
    /// List `path` without reading the files directly inside it.
    #[must_use]
    pub fn list_only(path: PathBuf) -> Self {
        Self::named(path, Grant::ListOnly)
    }

    /// Read and execute the one file `path`.
    #[must_use]
    pub fn read_file(path: PathBuf) -> Self {
        Self::named(path, Grant::ReadFile)
    }

    /// Read, execute, and relocate anything beneath the directory `path`.
    #[must_use]
    pub fn read_tree(path: PathBuf) -> Self {
        Self::named(path, Grant::ReadTree)
    }

    /// Read, write, and truncate the one existing file `path`.
    #[must_use]
    pub fn write_file(path: PathBuf) -> Self {
        Self::named(path, Grant::WriteFile)
    }

    /// Write and truncate the one existing file `path`, with no read right.
    #[must_use]
    pub fn write_only_file(path: PathBuf) -> Self {
        Self::named(path, Grant::WriteOnlyFile)
    }

    /// Modify anything beneath the directory `path`, with no read right.
    #[must_use]
    pub fn write_only_tree(path: PathBuf) -> Self {
        Self::named(path, Grant::WriteOnlyTree)
    }

    /// Read, execute, and modify anything beneath the directory `path`.
    #[must_use]
    pub fn write_tree(path: PathBuf) -> Self {
        Self::named(path, Grant::WriteTree)
    }

    fn named(path: PathBuf, grant: Grant) -> Self {
        Self {
            path,
            grant,
            allow_vanished: false,
        }
    }

    /// Whether this grant alone lets the child open `path` for reading.
    #[must_use]
    pub fn reads(&self, path: &Path) -> bool {
        match self.grant {
            Grant::ReadTree | Grant::WriteTree => path.starts_with(&self.path),
            Grant::ReadFile | Grant::WriteFile => path == self.path,
            Grant::ListOnly | Grant::WriteOnlyTree | Grant::WriteOnlyFile => false,
        }
    }

    /// Whether this grant alone lets the child modify `path`.
    #[must_use]
    pub fn writes(&self, path: &Path) -> bool {
        match self.grant {
            Grant::WriteTree | Grant::WriteOnlyTree => path.starts_with(&self.path),
            Grant::WriteFile | Grant::WriteOnlyFile => path == self.path,
            Grant::ReadTree | Grant::ReadFile | Grant::ListOnly => false,
        }
    }

    /// Mark a grant found by walking a granted directory: it may have
    /// vanished by the time the ruleset opens it.
    #[must_use]
    pub(crate) fn enumerated(mut self) -> Self {
        self.allow_vanished = true;
        self
    }
}

/// Whether any compiled grant lets the child read `path`.
///
/// Grants are compiled from canonical paths. A query for a file that has not
/// been created yet cannot itself be canonicalized, so the resolution the
/// grants were compiled under ([`physical`]) decides its identity here.
#[must_use]
pub fn grants_read(grants: &[PathGrant], path: &Path) -> bool {
    let path = physical(path);
    grants.iter().any(|grant| grant.reads(&path))
}

/// Drop repeated grants. A named spelling of a grant wins over an enumerated
/// one for the same path and right: a named target must not be softened into
/// one that may vanish silently.
pub(super) fn dedupe(grants: Vec<PathGrant>) -> Vec<PathGrant> {
    let mut deduped: Vec<PathGrant> = Vec::new();
    for grant in grants {
        match deduped
            .iter_mut()
            .find(|kept| kept.path == grant.path && kept.grant == grant.grant)
        {
            Some(kept) => kept.allow_vanished &= grant.allow_vanished,
            None => deduped.push(grant),
        }
    }
    deduped
}
