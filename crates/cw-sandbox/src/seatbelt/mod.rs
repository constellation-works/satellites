//! macOS Seatbelt: a profile written clause by clause, and the command
//! that runs a program under it.
//!
//! A caller starts a [`Profile`], adds clauses in the order it wants them
//! decided, and ends with [`Profile::confine`]:
//!
//! 1. [`Profile::deny_default`], or [`Profile::empty`] and the caller's own
//!    start through [`Profile::raw`].
//! 2. [`Profile::write_rules`]: the write rules, in rule order.
//! 3. [`Profile::pin_denied_ancestors`]: the directories above each denied
//!    path, so none can be renamed aside.
//! 4. The caller's own clauses, a re-allow for one program among them.
//! 5. [`Profile::read_denies`]: last, so a read deny outranks them. Each
//!    also refuses the rename of what it denies.
//!
//! The three rule clauses are separate calls so that a caller's lines keep
//! their place between them. SBPL takes the last clause that matches, among
//! those that name the operation alike: on macOS 27 a clause that names one
//! operation wins over a general one such as `file-read*`, wherever each
//! stands. [`Profile::raw`] says what a caller's line has to name.
//!
//! [`probe`] says whether a child can be confined here, and [`probe_once`]
//! asks once and remembers. The trial is run, since finding the wrapper is
//! not enough: a process already inside a Seatbelt sandbox cannot apply
//! another profile.
//!
//! The profile text builds on every Unix, so a caller can compare it with
//! a stored copy anywhere. Running a child needs macOS.

mod filter;
mod pin;
mod probe;
mod profile;
#[cfg(test)]
mod tests;

pub use filter::{deny_rule_reaches, escape, literal, regex_escape, subpath};
pub use probe::{Probe, WRAPPER, probe, probe_once};
pub use profile::{Network, Profile, ReadBoundary};
