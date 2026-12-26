//! Typed Git failures, their shared error kinds, and the full object id type.

use cw_base::Kind;
use cw_supervise::StopSignal;
use std::fmt;
use std::time::Duration;

/// A full Git object id. Git repositories use 40 or 64 hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ObjectId(String);

impl ObjectId {
    pub(crate) fn parse(id: &str) -> Option<Self> {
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

/// Why a Git call or object read failed.
///
/// Match the variant for details or use [`Error::kind`] for a shared
/// classification. Stable error codes belong to the caller.
///
/// Not `#[non_exhaustive]`: a program that wraps it gives every variant a
/// code, so adding a variant is meant to break its match.
///
/// Each variant with named fields is `#[non_exhaustive]`: match them with
/// `..`, because a compatible release may add a field.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The input cannot be used as a revision operand.
    #[non_exhaustive]
    #[error("{rev:?} is not a revision")]
    RevInvalid {
        /// The supplied revision.
        rev: String,
    },
    /// The revision names no commit.
    #[non_exhaustive]
    #[error("{rev:?} names no commit")]
    RevUnknown {
        /// The supplied revision.
        rev: String,
    },
    /// The requested path at the commit is a file, link or submodule.
    #[non_exhaustive]
    #[error("{path:?} is not a directory at the commit")]
    NotDirectory {
        /// The supplied directory path.
        path: String,
    },
    /// The requested path at the commit is a directory.
    #[non_exhaustive]
    #[error("{path:?} is not a file at the commit")]
    NotFile {
        /// The supplied path.
        path: String,
    },
    /// A named object is missing from the repository.
    #[non_exhaustive]
    #[error("object {object} is missing from the repository")]
    ObjectMissing {
        /// The full id of the missing object.
        object: ObjectId,
    },
    /// The combined size of the requested blobs, or the bytes of a tree
    /// listing, exceed the limit.
    #[non_exhaustive]
    #[error("Git blobs or listing exceed the {limit}-byte limit")]
    TooLarge {
        /// The byte limit.
        limit: u64,
    },
    /// Git could not be started or supervised.
    #[error("cannot run git: {0}")]
    Unavailable(#[source] cw_supervise::Error),
    /// Git exited with a code the call did not accept, or with a signal.
    #[non_exhaustive]
    #[error("git {call} failed (exit code {code:?}): {stderr}")]
    Failed {
        /// The subcommand name.
        call: &'static str,
        /// The exit code, absent when Git was terminated by a signal.
        code: Option<i32>,
        /// Git's diagnostic text, with a marker if capture was truncated or incomplete.
        stderr: String,
    },
    /// A Git call ran past its deadline.
    #[non_exhaustive]
    #[error("git {call} ran past its {deadline:?} deadline")]
    TimedOut {
        /// The subcommand name.
        call: &'static str,
        /// The effective deadline.
        deadline: Duration,
    },
    /// The supervising process received a stop signal during the Git call.
    #[non_exhaustive]
    #[error("git {call} interrupted by {}", .signal.name())]
    Interrupted {
        /// The subcommand name.
        call: &'static str,
        /// The signal that interrupted the call.
        signal: StopSignal,
    },
    /// Git produced more stdout than the call allowed.
    #[non_exhaustive]
    #[error("git {call} exceeded its stdout limit")]
    OutputLimit {
        /// The subcommand name.
        call: &'static str,
    },
    /// Git returned malformed or incomplete output.
    #[non_exhaustive]
    #[error("git {call} returned unreadable output")]
    Unreadable {
        /// The subcommand name.
        call: &'static str,
    },
}

impl Error {
    /// Classify the failure for callers that do not need Git-specific details.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::RevInvalid { .. }
            | Self::NotDirectory { .. }
            | Self::NotFile { .. }
            | Self::TooLarge { .. } => Kind::Refused,
            Self::RevUnknown { .. } | Self::ObjectMissing { .. } => Kind::NotFound,
            Self::Unavailable(_) => Kind::Config,
            Self::Failed { .. }
            | Self::TimedOut { .. }
            | Self::Interrupted { .. }
            | Self::OutputLimit { .. } => Kind::Io,
            Self::Unreadable { .. } => Kind::Internal,
        }
    }
}
