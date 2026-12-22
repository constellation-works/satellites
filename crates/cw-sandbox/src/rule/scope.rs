//! The write rules that came from one policy root.

use std::path::Path;

/// The positive write rules that came from one policy root.
///
/// A rule in `rules` grants what it was written to grant and nothing a link
/// redirects it to: the path it names must be its own physical path, and
/// lie under `root`. Rules the caller added from elsewhere are not listed,
/// and are resolved to their physical paths instead.
#[derive(Debug, Clone, Copy)]
pub struct WriteScope<'a> {
    /// The canonical root the listed rules were resolved from.
    pub root: &'a Path,
    /// The listed rules, exactly as they appear in the write rules.
    pub rules: &'a [String],
}

impl WriteScope<'_> {
    /// Whether `rule` is one of the listed rules.
    #[must_use]
    pub(crate) fn lists(&self, rule: &str) -> bool {
        self.rules.iter().any(|listed| listed == rule)
    }

    /// Whether a listed rule's path `entry`, which resolved to `physical`,
    /// kept its place: the two are the same path, under the root.
    #[must_use]
    pub(crate) fn keeps(&self, entry: &Path, physical: &Path) -> bool {
        entry == physical && physical.starts_with(self.root)
    }
}
