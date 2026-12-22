//! What a rule list asks for and its mounts do not hold.

use std::fmt;
use std::path::PathBuf;

use super::grant::Unsatisfied;
use super::rule::{Rules, exact_or_subtree_root, is_exact_or_subtree, overlaps_writable_root};
use crate::error::{Error, Result};

/// What [`Plan::rules`](super::Plan::rules) could not mount.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a deny listed here is not held by the plan"]
#[non_exhaustive]
pub struct Unmounted {
    /// The narrow re-allows with no path on disk, in rule order. Each stays
    /// under the read-only mount around it.
    pub grants: Vec<Unsatisfied>,
    /// The denies [`Unmountable::Refuse`](super::Unmountable::Refuse) would
    /// have refused the plan for, in rule order, so none under that mode.
    ///
    /// A wildcard deny is here even when each path it matches now is
    /// mounted: a name created later is not held. A deny that no writable
    /// mount reaches needs no mount, and is not here, unless it matches a
    /// dangling link: that one is here wherever it is. Under
    /// [`Unmountable::Defer`](super::Unmountable::Defer) a deny whose path
    /// cannot be inspected is here too, since it is not known to be held.
    pub denies: Vec<UnmountedDeny>,
}

/// A deny that the plan's mounts do not hold, or not completely.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct UnmountedDeny {
    /// The rule, without its `!`.
    pub rule: String,
    /// Why no mount holds it.
    pub reason: String,
}

impl fmt::Display for UnmountedDeny {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "deny rule `{}` is not held by a mount: {}",
            self.rule, self.reason
        )
    }
}

/// Why no mount holds the deny `denied`, whose mounts are `paths`, or
/// `None` when they hold it or nothing needs to.
pub(super) fn unheld(
    rules: &Rules<'_>,
    denied: &str,
    paths: &[PathBuf],
    writable: &[PathBuf],
) -> Result<Option<String>> {
    // Exact and subtree rules bypass wildcard expansion. A dangling link
    // still has a directory entry even though it has no mount source.
    if paths.is_empty()
        && let Some(root) = exact_or_subtree_root(denied)
    {
        match root.symlink_metadata() {
            Ok(metadata) if metadata.is_symlink() => {
                return Ok(Some(format!(
                    "it matches dangling link `{}`",
                    root.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io("inspect denied path", root, error)),
        }
    }
    // A missing path cannot receive a read-only mount, and a wildcard
    // names paths that do not exist yet.
    if (!is_exact_or_subtree(denied) || paths.is_empty())
        && overlaps_writable_root(denied, writable)
    {
        let reason = if paths.is_empty() && is_exact_or_subtree(denied) {
            "its path does not exist, so nothing can be mounted read-only there, and a \
             writable mount reaches it"
        } else {
            "a mount cannot hold a wildcard for names created later, and a writable mount \
             reaches it"
        };
        return Ok(Some(reason.to_owned()));
    }
    // A dangling match has nothing to mount read-only, and its target can
    // be created through it.
    let dangling = rules.expanded.get(denied).and_then(|matches| {
        matches
            .iter()
            .find(|entry| entry.target.resolved().is_none())
    });
    Ok(dangling.map(|dangling| {
        format!(
            "it matches dangling link `{}`, whose target could be created through it",
            dangling.entry.display()
        )
    }))
}
