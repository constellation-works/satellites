//! A temporary Git repository with isolated configuration for tests.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

use crate::{Git, Reply};

/// System program directories used to find Git in tests.
pub const SEARCH_PATH: &str = "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin";

/// A fresh repository on `main`, with a fixed test identity and signing off.
///
/// The temporary directory is removed when the fixture is dropped. All
/// setup calls use the sealed environment.
pub struct TestRepo {
    _temp: TempDir,
    root: PathBuf,
    sealed: Git,
}

impl TestRepo {
    /// Create an empty repository in a private temporary root.
    ///
    /// # Errors
    ///
    /// Returns an error if the temporary root or Git setup fails.
    pub fn new() -> Result<Self, Error> {
        let mut builder = tempfile::Builder::new();
        builder.prefix("cw-git-");
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let temp = builder.tempdir()?;
        let root = temp.path().canonicalize()?;
        let sealed = Git::sealed(&root, Some(SEARCH_PATH.into()));
        let repo = Self {
            _temp: temp,
            root,
            sealed,
        };
        repo.git(["init", "--quiet", "--template=", "--initial-branch=main"])?;
        for (name, value) in [
            ("user.name", "Test User"),
            ("user.email", "test@example.invalid"),
            ("commit.gpgSign", "false"),
            ("tag.gpgSign", "false"),
        ] {
            repo.git(["config", "--local", name, value])?;
        }
        Ok(repo)
    }

    /// The resolved temporary repository root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// A sealed Git runner pointed at this fixture's repository.
    pub fn sealed(&self) -> &Git {
        &self.sealed
    }

    /// Run a subcommand and its raw arguments for fixture setup, with
    /// bounded capture and the sealed profile.
    ///
    /// # Errors
    ///
    /// Returns a Git error if the command cannot complete successfully.
    pub fn git<I, S>(&self, args: I) -> Result<Reply, crate::Error>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        self.sealed.run_fixture(args)
    }

    /// Stage all changes and commit with `message`.
    ///
    /// # Errors
    ///
    /// Returns a Git error if staging or committing fails.
    pub fn commit_all(&self, message: &str) -> Result<(), crate::Error> {
        self.git(["add", "-A"])?;
        self.git(["commit", "--quiet", "-m", message])?;
        Ok(())
    }
}

/// Failure creating or initializing a test repository.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The private temporary root could not be created or resolved.
    #[error("cannot prepare the temporary Git root: {0}")]
    Temp(#[from] std::io::Error),
    /// A Git setup call failed.
    #[error(transparent)]
    Git(#[from] crate::Error),
}
