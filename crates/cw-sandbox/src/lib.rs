//! Confine a child process: path rules, inherited descriptors, Linux
//! Landlock, Linux Bubblewrap, macOS Seatbelt and a call broker.
//!
//! The crate compiles a confinement and attaches it to a
//! [`std::process::Command`]. It does not run, wait for or stop the child,
//! and it does not build the child's environment. It reads no environment
//! variable and ships no list of system paths: every root arrives as an
//! argument.
//!
//! - [`rule`]: the path glob grammar, an ordered rule list where the last
//!   match wins, and expansion of rules against the filesystem. Any target.
//! - [`path`]: the physical location of a path that need not exist, and
//!   creating a write root there. Unix.
//! - [`fd`]: handing a child chosen descriptors at fixed numbers. Unix.
//! - [`landlock`]: grants and the carve-out on every Unix; the ruleset on
//!   Linux.
//! - [`seatbelt`]: a macOS Seatbelt profile written clause by clause, the
//!   trial that says whether one can be applied, and the command that runs
//!   a program under it. Unix to write a profile; macOS to run under one.
//! - [`bwrap`]: a Bubblewrap argument list written clause by clause, the
//!   trusted wrapper that runs it, and the trial that says whether a child
//!   can be confined. Unix to write a plan; Linux to run under one.
//! - [`broker`]: a per-run socket on which a host serves calls to its
//!   confined child, with each peer placed by the kernel. Unix; peers are
//!   authenticated on Linux and macOS.
//!
//! Every failure of a confinement is a refusal made before the child
//! starts. A right the kernel cannot hold, or a path that cannot be
//! resolved, is an [`Error`]; there is no weaker mode. The broker fails the
//! same way: a peer it cannot place is closed, never served.
//!
//! The crate uses `libc` in [`fd`] and in the Landlock ruleset, for the
//! calls a child makes between `fork` and `exec` and for the three Landlock
//! syscalls, in [`broker`] and what it asks about a process, to read a
//! process's identity and a socket peer's credentials, in the Seatbelt
//! probe, to ask the kernel whether this process is already sandboxed, and
//! in [`bwrap`]'s `descriptor.rs` and `probe/linux.rs`, to open and inspect
//! a mount source, keep it open across `exec`, and drop to another user for
//! a trial.

#![deny(unsafe_code)]

#[cfg(unix)]
pub mod broker;
#[cfg(unix)]
pub mod bwrap;
mod error;
#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "mapping descriptors into a child between fork and exec needs libc"
)]
pub mod fd;
#[cfg(unix)]
pub mod landlock;
#[cfg(unix)]
pub mod path;
// Rule expansion needs only the lexical join. Keep the physical path API on Unix.
#[cfg(not(unix))]
#[path = "path/join.rs"]
mod path;
#[cfg(unix)]
mod process;
pub mod rule;
#[cfg(unix)]
pub mod seatbelt;

pub use error::{Error, Result, Right};

/// The README, so that its code blocks are compiled with the doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;

/// Portable rules do not make the Unix path or enforcement APIs available.
///
/// ```compile_fail
/// use cw_sandbox::path;
/// ```
///
/// ```compile_fail
/// use cw_sandbox::landlock;
/// ```
///
/// ```compile_fail
/// use cw_sandbox::bwrap;
/// ```
///
/// ```compile_fail
/// use cw_sandbox::seatbelt;
/// ```
#[cfg(all(doctest, not(unix)))]
struct UnsupportedPlatform;
