//! Path rules: the glob grammar, an ordered rule list, and expansion against the filesystem.
//!
//! A rule is an absolute path glob. In a [`List`] a rule may be negated
//! with a leading `!`, and the last rule that matches a path decides it.

mod expand;
mod glob;
mod list;
mod scope;

pub(crate) use expand::expand_beneath;
pub use expand::{Match, Matches, Target, expand, expand_each};
#[cfg(unix)]
pub(crate) use expand::{canonical_existing, static_prefix};
pub use glob::Glob;
pub use list::List;
pub use scope::WriteScope;

/// The path named by a trailing subtree wildcard, including the root itself.
#[cfg(unix)]
pub(crate) fn subtree_root(rule: &str) -> &str {
    match rule.strip_suffix("/**") {
        Some("") => "/",
        Some(root) => root,
        None => rule,
    }
}
