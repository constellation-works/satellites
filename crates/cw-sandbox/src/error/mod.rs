//! Why a confinement could not be compiled or applied, using `cw-base` for error kinds.
//!
//! `Display` carries only this layer's sentence; the operating-system cause
//! stays on [`std::error::Error::source`]. Every variant is a refusal made
//! before the child starts: nothing here reports a weaker confinement.

use cw_base::Kind;
use std::io;
use std::path::{Path, PathBuf};

/// What a caller asked the kernel's Landlock to hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    /// Any ruleset at all: the read rights and the right to relocate files.
    Ruleset,
    /// Confining writes, truncation included.
    Write,
    /// Refusing or restricting TCP bind and connect.
    Tcp,
}

impl Right {
    fn need(self) -> &'static str {
        match self {
            Self::Ruleset => "a Landlock ruleset",
            Self::Write => "confining writes, truncation included,",
            Self::Tcp => "confining TCP",
        }
    }
}

/// Why a confinement could not be compiled or applied.
///
/// Not `#[non_exhaustive]`: a unit that wraps it gives every variant a
/// stable code, so adding a variant is meant to break its match.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A filesystem operation failed.
    #[error("cannot {action} `{}`", path.display())]
    Io {
        /// What was being attempted, as a verb phrase ("read glob root").
        action: &'static str,
        /// The path it was attempted on.
        path: PathBuf,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// A system call that names no path failed.
    #[error("cannot {action}")]
    Kernel {
        /// What was being attempted, as a verb phrase.
        action: &'static str,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// The kernel refused a rule for one path.
    #[error("landlock_add_rule failed for `{}`", path.display())]
    AddRule {
        /// The path the rule named.
        path: PathBuf,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// The kernel's Landlock cannot hold a right the caller asked for. No
    /// weaker ruleset is built in its place.
    #[error(
        "{} requires Landlock ABI {required} or later; this kernel supports ABI {abi}",
        right.need()
    )]
    Unsupported {
        /// The right that was asked for.
        right: Right,
        /// The first ABI that can hold it.
        required: i64,
        /// The ABI the kernel reported; negative when it has no Landlock.
        abi: i64,
    },
    /// A rule is not a glob this crate can translate.
    #[error("invalid filesystem glob `{rule}`: {reason}")]
    Glob {
        /// The rule body, without a leading `!`.
        rule: String,
        /// Why the translation was refused.
        reason: String,
    },
    /// No ancestor of a path exists, so nothing can be resolved or created
    /// under it.
    #[error("{what} `{}` has no existing ancestor", path.display())]
    NoAncestor {
        /// What the path is: "glob root" or "write root".
        what: &'static str,
        /// The path.
        path: PathBuf,
    },
    /// A path that had to exist did not resolve to a physical location.
    #[error("{what} `{}` must exist and resolve canonically", path.display())]
    Unresolved {
        /// What the path is: "glob search root" or "glob match".
        what: &'static str,
        /// The path.
        path: PathBuf,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// A path holds a NUL byte and cannot be passed to the kernel.
    #[error("landlock path `{}` contains an interior NUL", path.display())]
    Nul {
        /// The path.
        path: PathBuf,
    },
    /// A path was relative. The crate resolves nothing against a working
    /// directory, so a path it would otherwise ignore or hand to the kernel
    /// as given is refused.
    #[error("{what} `{}` is not an absolute path", path.display())]
    Relative {
        /// What the path is: "read root", "read deny", "write root".
        what: &'static str,
        /// The path as given.
        path: PathBuf,
    },
    /// A write root that had to be created would be reached through a
    /// symbolic link. It is created where it was resolved, never through a
    /// link.
    #[error(
        "write root `{}` resolves through symbolic link `{}`; a write root is created where it \
         was resolved, never through a link",
        root.display(),
        link.display()
    )]
    Link {
        /// The write root as the caller named it.
        root: PathBuf,
        /// The component that is a link.
        link: PathBuf,
    },
    /// A write root that had to be created would be reached through
    /// something that is not a directory.
    #[error(
        "write root `{}` resolves through non-directory `{}`",
        root.display(),
        component.display()
    )]
    NotDirectory {
        /// The write root as the caller named it.
        root: PathBuf,
        /// The component that is not a directory.
        component: PathBuf,
    },
    /// A write root resolved to another place once it was created.
    #[error(
        "write root `{}` resolved to `{}` after creation but was resolved as `{}` before it; a \
         write root cannot change where it points between the two",
        root.display(),
        created.display(),
        expected.display()
    )]
    Moved {
        /// The write root as the caller named it.
        root: PathBuf,
        /// Where the created directory resolved.
        created: PathBuf,
        /// Where it resolved before it was created.
        expected: PathBuf,
    },
    /// The directory a broker's run directories are created under is not a
    /// private directory of this user, or could not be shown to be one.
    #[error("broker directory `{}` is not a private directory of this user", path.display())]
    Parent {
        /// The directory as the caller named it.
        path: PathBuf,
        /// Why it was refused.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// A broker socket's path does not fit a socket address. The socket is
    /// never moved somewhere shorter: a temporary directory is one a
    /// sandbox may replace or write.
    #[error(
        "broker socket path `{}` is {length} bytes and a socket address holds {limit}; use a \
         shorter directory",
        path.display()
    )]
    SocketPath {
        /// The path the socket would have had.
        path: PathBuf,
        /// Its length in bytes.
        length: usize,
        /// The longest path a socket address holds.
        limit: usize,
    },
    /// The sandbox a broker's peers must be inside could not be identified.
    #[error("cannot anchor the broker to sandbox process {pid}: {reason}")]
    Anchor {
        /// The pid of the sandbox process the caller spawned.
        pid: u32,
        /// What could not be established.
        reason: &'static str,
    },
    /// A write rule listed in a scope does not keep its physical path: a
    /// link redirects it, it is not spelled as the filesystem resolves it,
    /// or it lies outside the scope's root.
    #[error(
        "write grant `{}` does not keep its physical path inside its scope",
        path.display()
    )]
    Scope {
        /// The rule's literal prefix, above its first wildcard.
        path: PathBuf,
    },
    /// A path that must be written into a profile is not UTF-8. A profile
    /// is text, and a clause naming another spelling would not match.
    #[error("{what} `{}` is not UTF-8 and cannot be written into a profile", path.display())]
    NotText {
        /// What the path is: "deny rule", "masked file".
        what: &'static str,
        /// The physical path.
        path: PathBuf,
    },
    /// No trusted copy of a sandbox wrapper is there to run.
    #[error("trusted {program} is not available at {tried}")]
    Wrapper {
        /// The wrapper's name.
        program: &'static str,
        /// The fixed paths that were tried.
        tried: String,
    },
    /// A path found by walking a directory is not beneath it. A bug to
    /// report.
    #[error(
        "glob candidate `{}` must remain beneath search root `{}`",
        candidate.display(),
        root.display()
    )]
    Escaped {
        /// The path the walk produced.
        candidate: PathBuf,
        /// The directory that was walked.
        root: PathBuf,
    },
}

impl Error {
    pub(crate) fn io(action: &'static str, path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self::Io {
            action,
            path: path.into(),
            source,
        }
    }

    /// How this failure is classified. Exhaustive, so a new variant decides.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::Io { .. } | Self::Kernel { .. } | Self::AddRule { .. } => Kind::Io,
            Self::Unsupported { .. }
            | Self::Glob { .. }
            | Self::NoAncestor { .. }
            | Self::Unresolved { .. }
            | Self::Nul { .. }
            | Self::Relative { .. }
            | Self::Link { .. }
            | Self::NotDirectory { .. }
            | Self::Moved { .. }
            | Self::Parent { .. }
            | Self::SocketPath { .. }
            | Self::Anchor { .. }
            | Self::Scope { .. }
            | Self::NotText { .. }
            | Self::Wrapper { .. } => Kind::Refused,
            Self::Escaped { .. } => Kind::Internal,
        }
    }
}

/// `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Refuse `path` unless it is absolute.
pub(crate) fn absolute(what: &'static str, path: &Path) -> Result<()> {
    if path.is_absolute() {
        return Ok(());
    }
    Err(Error::Relative {
        what,
        path: path.to_path_buf(),
    })
}
