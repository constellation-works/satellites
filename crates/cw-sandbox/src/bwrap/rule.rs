//! Which paths a rule list mounts.
//!
//! Bubblewrap mounts paths that exist. A rule with no wildcard, or with one
//! trailing `/**`, names one path and mounts it; any other rule mounts each
//! path it matches now, found by one walk shared with every other such
//! rule. What a rule cannot mount is decided by the plan's rule clause.

use std::collections::BTreeSet;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result, absolute};
use crate::path::{below, keeps_place, physical};
use crate::rule::{
    Glob, List, Matches, WriteScope, canonical_existing, expand_each, static_prefix,
};

/// The most links followed on the way of one path. Linux follows 40.
const MAX_LINKS: u32 = 40;

/// A write rule list, compiled and expanded once.
///
/// The plan's clauses that read the rules all read this value, so the
/// mounts, the refusals and what a caller compares after the run come from
/// one walk of the filesystem.
#[derive(Debug)]
pub struct Rules<'a> {
    pub(super) modify: &'a [String],
    pub(super) scope: Option<WriteScope<'a>>,
    pub(super) list: List<'a>,
    pub(super) expanded: Matches<'a>,
    pub(super) writable_roots: Vec<PathBuf>,
    /// The entries above a mounted deny that are under the private `/tmp`
    /// and under no writable root.
    pub(super) scratch_anchors: BTreeSet<PathBuf>,
}

impl<'a> Rules<'a> {
    /// Compile `modify` and find what it mounts.
    ///
    /// Each rule is an absolute path glob; one with a leading `!` denies.
    /// A rule listed in `scope` must keep its place: its literal part is
    /// its own physical path under the scope's root, and so is every path
    /// it mounts.
    ///
    /// # Errors
    ///
    /// [`Error::Relative`] for any relative rule, positive or `!`-marked,
    /// checked before the filesystem is read; [`Error::Glob`] for a rule
    /// that cannot be compiled; [`Error::Scope`] for a scoped rule that a
    /// link redirects or that lies outside its root; and [`Error::Io`],
    /// [`Error::NoAncestor`] or [`Error::Unresolved`] when the filesystem
    /// cannot be walked.
    pub fn expand(modify: &'a [String], scope: Option<WriteScope<'a>>) -> Result<Self> {
        require_absolute(modify)?;
        let list = List::compile(modify)?;
        if let Some(scope) = &scope {
            for rule in modify.iter().filter(|rule| scope.lists(rule)) {
                let prefix = static_prefix(rule);
                if !(keeps_place(&prefix)? && prefix.starts_with(scope.root)) {
                    return Err(Error::Scope { path: prefix });
                }
            }
        }
        let expanded = expand_each(
            modify
                .iter()
                .map(|rule| rule.strip_prefix('!').unwrap_or(rule))
                .filter(|body| !is_exact_or_subtree(body)),
        )?;
        let mut rules = Self {
            modify,
            scope,
            list,
            expanded,
            writable_roots: Vec::new(),
            scratch_anchors: BTreeSet::new(),
        };
        let mut roots = BTreeSet::new();
        for (index, rule) in modify.iter().enumerate() {
            // A narrow re-allow that a later deny covers is never bound.
            let shadowed = rules.is_narrow_reallow(index)
                && exact_or_subtree_root(rule).is_some_and(|anchor| !rules.list.allows(&anchor));
            if rule.starts_with('!') || shadowed {
                continue;
            }
            roots.extend(rules.mount_paths(rule, false, true)?);
        }
        rules.writable_roots = roots.into_iter().collect();
        for denied in modify.iter().filter_map(|rule| rule.strip_prefix('!')) {
            for path in rules.mount_paths(denied, false, false)? {
                for ancestor in path.ancestors().skip(1) {
                    if ancestor.starts_with("/tmp")
                        && ancestor != Path::new("/tmp")
                        && !rules
                            .writable_roots
                            .iter()
                            .any(|root| ancestor.starts_with(root))
                    {
                        rules.scratch_anchors.insert(ancestor.to_path_buf());
                    }
                }
            }
        }
        Ok(rules)
    }

    /// The existing paths each rule with a wildcard matched, keyed by the
    /// rule without its `!`. A rule with no wildcard, or with only a
    /// trailing `/**`, names its path itself and is not listed.
    #[must_use]
    pub fn expansion(&self) -> &Matches<'a> {
        &self.expanded
    }

    /// The paths the positive rules mount writable, each resolved. A narrow
    /// re-allow that the list as a whole no longer allows is not among them.
    #[must_use]
    pub fn writable_roots(&self) -> &[PathBuf] {
        &self.writable_roots
    }

    /// The mount sources for one rule body. `scoped` is false for a deny,
    /// which is mounted wherever it resolves.
    pub(super) fn mount_paths(
        &self,
        rule: &str,
        require_match: bool,
        scoped: bool,
    ) -> Result<Vec<PathBuf>> {
        let scope = self
            .scope
            .as_ref()
            .filter(|scope| scoped && scope.lists(rule));
        if is_exact_or_subtree(rule) {
            let root = Path::new(crate::rule::subtree_root(rule));
            if !root.exists() && !require_match {
                return Ok(Vec::new());
            }
            let path = canonical_existing(root, "sandbox mount")?;
            if scope.is_some_and(|scope| !scope.keeps(root, &path)) {
                return Err(Error::Scope {
                    path: root.to_path_buf(),
                });
            }
            return Ok(vec![path]);
        }
        let matches = self.expanded.get(rule).ok_or_else(|| Error::Unexpanded {
            rule: rule.to_owned(),
        })?;
        if require_match && matches.is_empty() {
            return Err(Error::NoMount {
                rule: rule.to_owned(),
                reason: "no existing path matches it",
            });
        }
        let matcher = scope.map(|_| Glob::new(rule)).transpose()?;
        let mut paths = Vec::new();
        for entry in matches {
            let Some(path) = entry.target.resolved() else {
                continue;
            };
            if let Some(scope) = scope {
                // The entry must resolve to itself, and the rule must still
                // match where it resolved.
                if !scope.keeps(&entry.entry, path)
                    || matcher.as_ref().is_some_and(|glob| !glob.matches(path))
                {
                    return Err(Error::Scope {
                        path: entry.entry.clone(),
                    });
                }
            }
            paths.push(path.to_path_buf());
        }
        if require_match && paths.is_empty() {
            return Err(Error::NoMount {
                rule: rule.to_owned(),
                reason: "it matches only dangling links",
            });
        }
        Ok(paths)
    }

    /// Whether the positive rule at `index` is a narrow re-allow.
    pub(super) fn is_narrow_reallow(&self, index: usize) -> bool {
        self.modify
            .get(index)
            .is_some_and(|rule| is_narrow_reallow(&self.modify[..index], rule))
    }
}

/// Refuse any rule in `modify`, positive or `!`-marked, whose path is not
/// absolute.
pub(super) fn require_absolute(modify: &[String]) -> Result<()> {
    for rule in modify {
        let (what, body) = match rule.strip_prefix('!') {
            Some(denied) => ("deny rule", denied),
            None => ("write rule", rule.as_str()),
        };
        absolute(what, Path::new(body))?;
    }
    Ok(())
}

/// Whether `rule` re-allows a path strictly beneath an earlier deny: a
/// positive rule with no wildcard, or one trailing `/**`, whose path is
/// inside the path of such a deny among `prior`.
pub(super) fn is_narrow_reallow(prior: &[String], rule: &str) -> bool {
    let Some(root) = exact_or_subtree_root(rule) else {
        return false;
    };
    prior
        .iter()
        .filter_map(|prior| prior.strip_prefix('!'))
        .filter_map(exact_or_subtree_root)
        .any(|denied| root != denied && root.starts_with(&denied))
}

pub(super) fn exact_or_subtree_root(rule: &str) -> Option<PathBuf> {
    is_exact_or_subtree(rule).then(|| PathBuf::from(crate::rule::subtree_root(rule)))
}

pub(super) fn is_exact_or_subtree(rule: &str) -> bool {
    let body = crate::rule::subtree_root(rule);
    !body.contains(['*', '?'])
}

/// Whether the deny `rule` can name a path under one of the writable
/// `roots`, now or after a name on the way to it was replaced.
pub(super) fn overlaps_writable_root(rule: &str, roots: &[PathBuf]) -> bool {
    let literal = static_prefix(rule);
    if passes_writable_directory(&literal, roots) {
        return true;
    }
    let prefix = physical(&literal);
    roots.iter().any(|root| {
        if !(root.starts_with(&prefix) || prefix.starts_with(root)) {
            return false;
        }
        // An existing regular file is bound as one file. It can be written,
        // but it cannot be used to create or rename a sibling, so it
        // overlaps the deny only when the deny can name that exact file. A
        // file with another hard link may also be a denied path under its
        // other name, which matching this path alone cannot rule out, so it
        // overlaps. A directory can hold any name and keeps the overlap of
        // its prefix.
        if root.is_file() {
            use std::os::unix::fs::MetadataExt as _;

            let Ok(metadata) = root.metadata() else {
                return true;
            };
            if metadata.nlink() != 1 {
                return true;
            }
            // Like expand_each, match the physical path and the spelling
            // of the same entry beneath the caller's literal prefix.
            return Glob::new(rule).map_or(true, |glob| {
                glob.matches(root)
                    || (prefix != literal
                        && root
                            .strip_prefix(&prefix)
                            .is_ok_and(|suffix| glob.matches(&below(&literal, suffix))))
            });
        }
        true
    })
}

/// Whether a name on the way of `path` is looked up in one of the writable
/// `roots`, or in a directory beneath one.
///
/// Such a name can be replaced, by a link for instance, so where the path
/// leads now does not settle where it leads later. Names are taken one at a
/// time, as the kernel takes them, and a link's own names in its place. A
/// name that does not exist is followed by name alone, as in [`physical`]. A
/// step that cannot be inspected counts as one that can be replaced.
fn passes_writable_directory(path: &Path, roots: &[PathBuf]) -> bool {
    // A root that is one regular file holds no names.
    let directories: Vec<&PathBuf> = roots.iter().filter(|root| !root.is_file()).collect();
    if directories.is_empty() {
        return false;
    }
    let (mut at, mut missing, mut links) = (PathBuf::new(), 0_usize, 0);
    let mut rest = path.to_path_buf();
    loop {
        let mut names = rest.components();
        let Some(name) = names.next() else {
            return false;
        };
        let mut after = names.as_path().to_path_buf();
        match name {
            Component::Prefix(_) | Component::RootDir => {
                at.push(name);
                missing = 0;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                at.pop();
                missing = missing.saturating_sub(1);
            }
            Component::Normal(name) => {
                if directories.iter().any(|root| at.starts_with(root)) {
                    return true;
                }
                at.push(name);
                if missing > 0 {
                    missing += 1;
                } else {
                    match at.symlink_metadata() {
                        Ok(metadata) if metadata.is_symlink() => {
                            links += 1;
                            let Ok(target) = at.read_link() else {
                                return true;
                            };
                            if links > MAX_LINKS {
                                return true;
                            }
                            at.pop();
                            after = target.join(after);
                        }
                        Ok(_) => {}
                        Err(error)
                            if matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                            ) =>
                        {
                            missing = 1;
                        }
                        Err(_) => return true,
                    }
                }
            }
        }
        rest = after;
    }
}
