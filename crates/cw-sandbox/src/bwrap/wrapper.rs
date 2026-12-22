//! The Bubblewrap binaries a caller may run.
//!
//! The distribution's `/usr/bin/bwrap` is root-owned by its package
//! manager and is accepted by its path. A caller may add one candidate of
//! its own, which gets the same guarantee from where it lives and who owns
//! it: a root-owned file under root-owned directories that neither group
//! nor others can write. A confined process runs as the unprivileged user,
//! so it can neither rewrite that file nor rename anything over it,
//! whatever its write rules bind. Nothing else is run as the wrapper, and
//! `PATH` is never read.

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The distribution's Bubblewrap.
pub const WRAPPER: &str = "/usr/bin/bwrap";

/// A Bubblewrap a plan may run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrapper {
    /// [`WRAPPER`], trusted by its path.
    Host,
    /// The caller's own binary at this absolute path, checked for root
    /// ownership each time it is about to run.
    Candidate(PathBuf),
}

impl Wrapper {
    /// The path this wrapper runs.
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::Host => Path::new(WRAPPER),
            Self::Candidate(path) => path,
        }
    }

    /// The path to run, checked now. [`Wrapper::Host`] is returned as it
    /// is. A candidate must be a regular, executable file that is not
    /// setuid or setgid, owned by root and not writable by group or
    /// others, and every directory above it must be a real directory with
    /// the same owner and no such write bit. A symbolic link at any level
    /// or a `..` component is refused. This checks trust at this instant.
    /// The command still names the candidate by path.
    ///
    /// # Errors
    ///
    /// [`Error::Untrusted`] for a candidate that fails the check.
    pub(crate) fn verified(&self) -> Result<PathBuf> {
        match self {
            Self::Host => Ok(PathBuf::from(WRAPPER)),
            Self::Candidate(path) => {
                verify_root_owned(path).map_err(|reason| Error::Untrusted {
                    path: path.clone(),
                    reason,
                })?;
                Ok(path.clone())
            }
        }
    }
}

/// What an entry on a trusted wrapper's path must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Entry {
    File,
    Directory,
}

/// Refuse a wrapper that any unprivileged user could have written: the file
/// itself, or any directory on its path through which it could be replaced.
pub(super) fn verify_root_owned(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt as _;

    if !path.is_absolute() {
        return Err(format!("{} is not an absolute path", path.display()));
    }
    if path
        .components()
        .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(format!("{} contains a parent component", path.display()));
    }
    let inspect = |candidate: &Path| {
        candidate
            .symlink_metadata()
            .map_err(|error| format!("inspect {}: {error}", candidate.display()))
    };
    let metadata = inspect(path)?;
    if let Some(reason) = ownership_refusal(
        Entry::File,
        metadata.file_type().is_file(),
        metadata.uid(),
        metadata.mode(),
    ) {
        return Err(format!("{} {reason}", path.display()));
    }
    for ancestor in path.ancestors().skip(1) {
        let metadata = inspect(ancestor)?;
        if let Some(reason) = ownership_refusal(
            Entry::Directory,
            metadata.file_type().is_dir(),
            metadata.uid(),
            metadata.mode(),
        ) {
            return Err(format!("{} {reason}", ancestor.display()));
        }
    }
    Ok(())
}

/// Why one entry disqualifies the wrapper, if it does. Takes values, so
/// every combination can be tested without a root-owned fixture.
pub(super) fn ownership_refusal(
    expected: Entry,
    kind_matches: bool,
    uid: u32,
    mode: u32,
) -> Option<&'static str> {
    if !kind_matches {
        return Some(match expected {
            Entry::File => "is not a regular file",
            Entry::Directory => "is not a real directory",
        });
    }
    if uid != 0 {
        return Some("is not owned by root");
    }
    if mode & 0o022 != 0 {
        return Some("is writable by group or others");
    }
    if expected == Entry::File {
        if mode & 0o6000 != 0 {
            return Some("is setuid or setgid");
        }
        if mode & 0o111 == 0 {
            return Some("is not executable");
        }
    }
    None
}
