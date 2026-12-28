//! One Git subcommand, with its options and operands assembled by role.

use std::ffi::OsString;
use std::process::Command;
use std::time::Duration;

use crate::{Error, ObjectId};

/// One Git subcommand and its arguments, stdin and run limits.
///
/// Choose the subcommand and options in source. Each option must have the
/// argument arity that the subcommand expects. Supply paths and other operands
/// separately from revisions so they are placed after the end-of-options
/// marker.
#[must_use]
pub struct Call {
    pub(crate) subcommand: &'static str,
    options: Vec<OsString>,
    revisions: Vec<Rev>,
    operands: Vec<OsString>,
    paths: Vec<Pathspec>,
    pub(crate) stdin: Option<Vec<u8>>,
    pub(crate) exits: &'static [i32],
    pub(crate) deadline: Option<Duration>,
    pub(crate) stdout_cap: usize,
}

impl Call {
    /// One run of `git <subcommand>`. Use a subcommand name from source.
    pub fn new(subcommand: &'static str) -> Self {
        Self {
            subcommand,
            options: Vec::new(),
            revisions: Vec::new(),
            operands: Vec::new(),
            paths: Vec::new(),
            stdin: None,
            exits: &[0],
            deadline: None,
            stdout_cap: 1 << 20,
        }
    }

    pub(crate) fn path_mode(&self) -> PathMode {
        if self.paths.is_empty() {
            PathMode::Inherited
        } else if self
            .paths
            .iter()
            .any(|path| matches!(path, Pathspec::Source(_)))
        {
            PathMode::Mixed
        } else {
            PathMode::Literal
        }
    }

    pub(crate) fn append_to(&self, command: &mut Command, mode: PathMode) {
        if mode == PathMode::Literal {
            command.arg("--literal-pathspecs");
        }
        command.arg(self.subcommand).args(&self.options);
        command.args(self.revisions.iter().map(|rev| rev.0.as_str()));
        if !(self.operands.is_empty() && self.paths.is_empty()) {
            command.arg("--");
        }
        command.args(&self.operands);
        for path in &self.paths {
            match path {
                Pathspec::Literal(path) if mode == PathMode::Mixed => {
                    let mut literal = OsString::from(":(literal)");
                    literal.push(path);
                    command.arg(literal);
                }
                Pathspec::Literal(path) => {
                    command.arg(path);
                }
                Pathspec::Source(pathspec) => {
                    command.arg(pathspec);
                }
            }
        }
    }

    /// Append a source-written option or fixed word.
    pub fn flag(mut self, flag: &'static str) -> Self {
        self.options.push(flag.into());
        self
    }

    /// Append an option that takes a required value. A long option uses
    /// `--name=value` and a short option uses two arguments, such as `-m value`.
    pub fn value(mut self, flag: &'static str, value: impl Into<OsString>) -> Self {
        let value = value.into();
        if flag.starts_with("--") {
            let mut option = OsString::from(flag);
            option.push("=");
            option.push(value);
            self.options.push(option);
        } else {
            self.options.push(flag.into());
            self.options.push(value);
        }
        self
    }

    /// Append a revision or ref name after the options.
    ///
    /// [`Rev`] says what is checked. `--` is omitted only when the call has no
    /// operand, literal input path, or source-written pathspec. Otherwise it
    /// follows the revisions, before operands and paths. Without `--`, some
    /// subcommands also take the text as a path. To name a commit and nothing
    /// else, pass the id from [`crate::Git::commit`].
    pub fn rev(mut self, rev: &Rev) -> Self {
        self.revisions.push(rev.clone());
        self
    }

    /// Append an operand that is neither a revision nor a path in the tree,
    /// such as a remote's URL, a refspec or a directory to create.
    ///
    /// It goes after `--`, before any literal path or source-written pathspec,
    /// with the supplied bytes. Git reads it by the subcommand's own rules, so
    /// check a value you did not write for what it may name there.
    pub fn operand(mut self, value: impl Into<OsString>) -> Self {
        self.operands.push(value.into());
        self
    }

    /// Append a literal path after `--`, preserving the supplied bytes.
    pub fn path(mut self, path: impl Into<OsString>) -> Self {
        self.paths.push(Pathspec::Literal(path.into()));
        self
    }

    /// Append a source-written pathspec after `--`, with Git's magic enabled.
    pub fn pathspec(mut self, pathspec: &'static str) -> Self {
        self.paths.push(Pathspec::Source(pathspec));
        self
    }

    /// Give the child these bytes on stdin, followed by EOF. The default is EOF.
    pub fn stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    /// Set the exit codes that are answers. The default is `&[0]`.
    pub fn exits(mut self, codes: &'static [i32]) -> Self {
        self.exits = codes;
        self
    }

    /// Override the repository's deadline for this call.
    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Set the maximum number of stdout bytes. The default is 1 MiB.
    pub fn stdout_cap(mut self, bytes: usize) -> Self {
        self.stdout_cap = bytes;
        self
    }
}

enum Pathspec {
    Literal(OsString),
    Source(&'static str),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathMode {
    Inherited,
    Literal,
    Mixed,
}

/// A revision or ref name that cannot be read as a Git option.
///
/// Only the form of the text is checked, not whether it names anything. To be
/// sure of a commit, resolve the text with [`crate::Git::commit`] and make the
/// revision from the id it returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rev(String);

impl Rev {
    /// Check the form of a revision for use as a call operand.
    ///
    /// # Errors
    ///
    /// [`Error::RevInvalid`] for an empty string, a leading dash, a NUL or a newline.
    pub fn new(rev: &str) -> Result<Self, Error> {
        if rev.is_empty() || rev.starts_with('-') || rev.contains(['\0', '\n']) {
            return Err(Error::RevInvalid {
                rev: rev.to_owned(),
            });
        }
        Ok(Self(rev.to_owned()))
    }

    /// Borrow the supplied revision text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A full object id is always a revision, so there is nothing to refuse.
impl From<&ObjectId> for Rev {
    fn from(id: &ObjectId) -> Self {
        Self(id.as_str().to_owned())
    }
}
