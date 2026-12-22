//! Bubblewrap arguments written clause by clause, and the wrapper that
//! runs them.
//!
//! Bubblewrap builds a mount namespace for one child from an ordered list
//! of options. This module writes the options a caller's rules need and
//! leaves the order to the caller, because the order is the policy: a
//! later mount covers an earlier one. It names no home directory, no
//! cache, no credential file and no runtime path of its own. A caller's
//! own options go between the clauses with [`Plan::raw`].
//!
//! A caller that starts from the host read-only writes, in this order:
//!
//! 1. [`Plan::host_readonly`], then [`Plan::git_metadata`] for a linked
//!    worktree under `/tmp`.
//! 2. [`Plan::restore_scratch`], before any writable bind.
//! 3. Its own `--bind PATH PATH` entries, with [`Plan::raw`]. The next
//!    clause accounts for these writable roots when applying denies.
//! 4. [`Plan::rules`]: the writable binds, then the denies and the narrow
//!    re-allows in rule order.
//! 5. [`Plan::alias`], for a directory shown a second time.
//! 6. [`Plan::mask`] and [`Plan::hide`], last of the mounts, so nothing
//!    shows a hidden path again.
//! 7. [`Plan::hold_at`], [`Plan::bind_by_descriptor`] and [`Plan::pin`],
//!    which put open objects in place of paths, after the clauses that
//!    read those paths.
//!
//! A caller that builds a root instead starts from [`Plan::empty_root`]
//! and adds what the child may see with [`Plan::runtime`] and its own
//! binds.
//!
//! A plan is text and open files until [`Plan::confine`] hands them to a
//! trusted wrapper: [`HOST`], or a candidate [`Wrapper`] that the plan
//! finds root-owned when it builds the command. Ask [`probe`] first: a
//! host can have the wrapper and still refuse the user namespace, and then
//! there is nothing weaker to fall back to.
//!
//! The arguments can be written on any Unix. Only Linux launches them.

#[expect(
    unsafe_code,
    reason = "opening and inspecting a mount source, and keeping it open across exec, need libc"
)]
mod descriptor;
mod git;
mod grant;
mod mask;
mod mount;
mod plan;
mod probe;
mod root;
mod rule;
#[cfg(test)]
mod tests;
mod unmounted;
mod wrapper;

use std::path::Path;

use crate::error::{Error, Result};

pub use descriptor::{Authority, Evidence};
pub use grant::{
    AnchorKind, Prepared, Unsatisfied, WriteGrant, prepare_write_grants, write_grants,
};
pub use mask::Mask;
pub use mount::Mounts;
pub use plan::{Network, Plan, Unmountable};
pub use probe::{Probe, Shortfall, probe, probe_as};
pub use rule::Rules;
pub use unmounted::{Unmounted, UnmountedDeny};
pub use wrapper::{HOST, Wrapper};

/// `path` as an argument. An argument list is text here, and another
/// spelling of a path that is not UTF-8 would name another path.
fn text<'a>(what: &'static str, path: &'a Path) -> Result<&'a str> {
    path.to_str().ok_or_else(|| Error::NotText {
        what,
        path: path.to_path_buf(),
    })
}
