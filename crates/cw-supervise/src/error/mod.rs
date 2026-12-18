//! What a run fails with.
//!
//! Errors report a failure to start or supervise the child, or an
//! unsupported platform. A timeout, an output overflow and a parent
//! interruption are [`End`](crate::End) values that carry what was captured.
//!
//! The crate stands alone: a unit that wraps [`Error`] maps each variant to
//! its own kind and code in its `From` impl.

use std::ffi::OsString;
use std::io;

/// Why a run did not produce an [`Outcome`](crate::Outcome).
///
/// Not `#[non_exhaustive]`: a unit that wraps it gives every variant a stable
/// code, so adding a variant is meant to break its match.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The child could not be started, its supervision could not be set up
    /// (signal handling, pipes, threads or collector capacity), or a
    /// required exit status could not be collected. Exhausting the 64
    /// reservations returns [`io::ErrorKind::WouldBlock`] before spawn.
    ///
    /// `source.kind()` tells "not installed" ([`io::ErrorKind::NotFound`])
    /// from "not allowed" or any other failure.
    #[error("cannot run {}", program.to_string_lossy())]
    Spawn {
        /// The program as the caller named it on the command.
        program: OsString,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// This platform is not Linux or macOS, so nothing is run.
    #[error("cannot run a supervised child on this platform: only Linux and macOS are supported")]
    Unsupported,
}
