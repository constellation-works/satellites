//! Linux Landlock: the ABI check, grants, the carve-out and the ruleset.
//!
//! Landlock has no deny, so the carve-out makes one from allows.
//!
//! Three steps, in this order. [`Scope::require`] checks the rights against
//! the kernel before anything is created. [`Boundary::grants`] compiles the
//! roots and their read restrictions into grants. `Ruleset::new` builds
//! the ruleset in the parent and `Ruleset::confine` attaches it to a
//! command. `Ruleset` exists on Linux only, so it is not linked here; the
//! grants compile on every Unix, so a caller can test what it would grant
//! on any host.

mod abi;
mod boundary;
mod carve;
mod grant;
#[cfg(target_os = "linux")]
#[expect(
    unsafe_code,
    reason = "the Landlock syscalls and the pre_exec hook that applies a ruleset need libc"
)]
mod ruleset;
#[cfg(all(test, unix))]
mod tests;

pub use abi::{MINIMUM_ABI, NETWORK_ABI, Probe, Scope, WRITE_ABI, abi, probe};
pub use boundary::{Boundary, Compiled, Extra, Notice};
pub use carve::carve_out;
pub use grant::{Grant, PathGrant, grants_read};
#[cfg(target_os = "linux")]
pub use ruleset::{Ruleset, tcp_connect_only};
