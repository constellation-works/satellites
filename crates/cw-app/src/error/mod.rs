//! What this crate fails with.
//!
//! One typed enum with a [`Kind`] and no code: the program that wraps it
//! names its own stable code, because the code is that program's contract.

use cw_base::{Kind, TimestampError};
use std::path::PathBuf;

pub(crate) const HOME_VAR: &str = "HOME";

/// Why resolving the data directory, or writing or reading the audit log,
/// failed.
///
/// Not `#[non_exhaustive]`: a program that wraps it gives every variant a
/// code, so adding a variant is meant to break its match.
///
/// Each variant with named fields is `#[non_exhaustive]`: match them with
/// `..`, because a compatible release may add a field.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Nothing named a data directory: no explicit root, no root variable
    /// and no `HOME`.
    #[non_exhaustive]
    #[error(
        "no data directory: pass a root explicitly or set {root_var} ({HOME_VAR} is not set either)"
    )]
    NoDataDir {
        /// The variable that would have named it, such as `NOTES_ROOT`.
        root_var: String,
    },
    /// A file operation on the audit log or its lock failed or was refused.
    #[error(transparent)]
    Fs(#[from] cw_fs::Error),
    /// The time a command started cannot be written as a timestamp.
    #[error(transparent)]
    Timestamp(#[from] TimestampError),
    /// An audit line could not be encoded.
    #[error("cannot encode an audit line")]
    Encode(#[source] serde_json::Error),
    /// A line of the audit log is not a valid audit line.
    #[non_exhaustive]
    #[error("{}: line {line} is not a valid audit line", path.display())]
    Corrupt {
        /// The audit log.
        path: PathBuf,
        /// The line, counted from 1.
        line: usize,
        /// What the parser reported.
        #[source]
        source: serde_json::Error,
    },
    /// A line of the audit log was written in a format newer than this build
    /// reads.
    #[non_exhaustive]
    #[error(
        "{}: line {line} has audit format {found}, newer than the {supported} this build reads; upgrade this tool",
        path.display()
    )]
    NewerFormat {
        /// The audit log.
        path: PathBuf,
        /// The line, counted from 1.
        line: usize,
        /// The format the line declares.
        found: u32,
        /// The newest format this build reads.
        supported: u32,
    },
    /// The log's newest line is in a format newer than this build writes,
    /// so this build does not append to it.
    #[non_exhaustive]
    #[error(
        "{}: the newest audit line has format {found}, newer than the {supported} this build writes; not appending; upgrade this tool",
        path.display()
    )]
    NewerLog {
        /// The audit log.
        path: PathBuf,
        /// The format of its newest line.
        found: u32,
        /// The newest format this build writes.
        supported: u32,
    },
    /// The log's last bytes, the 128 KiB an append reads, hold no whole line
    /// with a readable format, so the format of its newest line is unknown
    /// and this build does not append to it.
    #[non_exhaustive]
    #[error(
        "{}: no whole audit line with a readable format in its last {tail} bytes, so its newest format is unknown; not appending",
        path.display()
    )]
    UnknownLog {
        /// The audit log.
        path: PathBuf,
        /// How many bytes of its end were read.
        tail: u64,
    },
    /// A command that is not itemized asked to admit audit items. Only a
    /// command [`crate::App::audit`] declares with [`crate::AuditMeta::itemized`]
    /// admits items.
    #[error("only an itemized command admits audit items")]
    NotItemized,
    /// An itemized command admitted items a second time. One command admits
    /// one batch.
    #[error("an itemized command admits one batch of audit items")]
    AlreadyAdmitted,
}

impl Error {
    /// How this failure is classified. Exhaustive, so a new variant decides.
    #[must_use]
    pub fn kind(&self) -> Kind {
        match self {
            Self::NoDataDir { .. } => Kind::Config,
            Self::Fs(error) => error.kind(),
            Self::Timestamp(error) => error.kind(),
            Self::Encode(_) => Kind::Internal,
            Self::Corrupt { .. } => Kind::Corrupt,
            Self::NewerFormat { .. } | Self::NewerLog { .. } => Kind::Incompatible,
            Self::UnknownLog { .. } => Kind::Corrupt,
            Self::NotItemized | Self::AlreadyAdmitted => Kind::Internal,
        }
    }
}

/// `Result` with this crate's [`Error`].
pub type Result<T, E = Error> = std::result::Result<T, E>;
