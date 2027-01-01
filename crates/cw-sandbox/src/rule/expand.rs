//! Expanding rules against the filesystem: the existing paths each matches.

#![expect(
    clippy::disallowed_methods,
    reason = "the rule expansion adapter: it walks directories and reads links as they are, \
              which cw-fs, built for owner-only files, refuses to do"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use super::glob::{self, Glob};
use crate::error::{Error, Result};
use crate::path::below;

/// The existing paths each rule matches, keyed by the rule as it was given.
pub type Matches<'a> = BTreeMap<&'a str, BTreeSet<Match>>;

/// One existing path a rule matches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub struct Match {
    /// The directory entry that matched, as the walk found it.
    pub entry: PathBuf,
    /// What that entry resolves to.
    pub target: Target,
}

/// What a matched directory entry resolves to.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Target {
    /// The entry's canonical path.
    Resolved(PathBuf),
    /// The entry is a symbolic link whose target does not exist; this holds
    /// the link's own contents. Nothing can be granted or mounted for it. A
    /// target created later, or a link pointed elsewhere, changes the match,
    /// so a caller comparing two expansions still sees it as a new match.
    Dangling(PathBuf),
}

impl Target {
    /// The canonical path, or `None` for a dangling link.
    #[must_use]
    pub fn resolved(&self) -> Option<&Path> {
        match self {
            Self::Resolved(path) => Some(path),
            Self::Dangling(_) => None,
        }
    }
}

/// Every existing path matched by any of `rules`, from one walk per search
/// root. A matched dangling link contributes its own entry: nothing exists
/// behind it to resolve, and naming the entry keeps it covered. A rule with
/// a leading `!` expands to what the rule without it matches, as in
/// [`expand_each`].
///
/// # Errors
///
/// As [`expand_each`].
pub fn expand(rules: &[String]) -> Result<BTreeSet<PathBuf>> {
    Ok(expand_each(rules.iter().map(String::as_str))?
        .into_values()
        .flatten()
        .map(|entry| match entry.target {
            Target::Resolved(target) => target,
            Target::Dangling(_) => entry.entry,
        })
        .collect())
}

/// Every existing path matched by each of `rules`, keyed by rule.
///
/// Rules must be absolute. A relative rule returns [`Error::NoAncestor`].
/// Rules are grouped by the directory their literal prefix resolves to, and
/// each such directory is walked once, however many rules share it. A
/// candidate is canonicalized at most once, however many rules it matches.
/// A rule with a leading `!` expands to what the rule without it matches:
/// the mark says how a rule list uses the rule, not which paths it names.
///
/// # Errors
///
/// [`Error::Glob`] for a rule that cannot be translated,
/// [`Error::NoAncestor`] and [`Error::Unresolved`] when a rule's search root
/// or one of its matches cannot be resolved, and [`Error::Io`] when a
/// directory under a search root cannot be read. No partial expansion is
/// returned.
pub fn expand_each<'a>(rules: impl IntoIterator<Item = &'a str>) -> Result<Matches<'a>> {
    let mut matches = Matches::new();
    let mut by_root: BTreeMap<PathBuf, Vec<(&str, Glob, PathBuf)>> = BTreeMap::new();
    for rule in rules {
        if matches.contains_key(rule) {
            continue;
        }
        matches.insert(rule, BTreeSet::new());
        let glob = Glob::new(rule)?;
        let prefix = static_prefix(rule);
        if !prefix.is_absolute() {
            return Err(Error::NoAncestor {
                what: "glob root",
                path: PathBuf::from(rule),
            });
        }
        let display_root = existing_ancestor(&prefix)?;
        let root = canonical_existing(&display_root, "glob search root")?;
        by_root
            .entry(root)
            .or_default()
            .push((rule, glob, display_root));
    }
    for (root, matchers) in by_root {
        let mut candidates = Vec::new();
        walk_paths(&root, &mut candidates)?;
        for candidate in candidates {
            let rendered = glob::render(&candidate);
            let relative = candidate
                .strip_prefix(&root)
                .map_err(|_error| Error::Escaped {
                    candidate: candidate.clone(),
                    root: root.clone(),
                })?;
            // Canonicalize a candidate at most once, however many rules it hits.
            let mut canonical: Option<Target> = None;
            for (rule, glob, display_root) in &matchers {
                if glob.matches_text(&rendered) || glob.matches(&below(display_root, relative)) {
                    let path = match &canonical {
                        Some(path) => path,
                        None => canonical.insert(match_target(&candidate)?),
                    };
                    matches.entry(rule).or_default().insert(Match {
                        entry: candidate.clone(),
                        target: path.clone(),
                    });
                }
            }
        }
    }
    Ok(matches)
}

/// Every existing path that a glob tail matches below a directory given as
/// a path.
///
/// Each rule is a directory and a tail. The directory is never read as glob
/// text: it is walked as the path it is, so a `*`, a `?`, a backslash or a
/// byte that is not UTF-8 in its name is itself. The tail is in the glob
/// grammar, starts with `/`, and is matched against each path below the
/// directory, written from that directory with a leading `/`. A directory
/// that does not exist, or whose path runs through something that is not a
/// directory, holds nothing to match. Rules that share a directory share one
/// walk. A matched dangling link contributes its own entry, as in
/// [`expand`].
///
/// # Errors
///
/// [`Error::Glob`] for a tail that cannot be translated,
/// [`Error::Unresolved`] when a directory cannot be resolved for any other
/// reason, a link loop included, or one of the matches cannot be resolved,
/// and [`Error::Io`] when a directory below one cannot be read.
pub(crate) fn expand_beneath(rules: &[(PathBuf, String)]) -> Result<BTreeSet<PathBuf>> {
    let mut by_directory: BTreeMap<&Path, Vec<Glob>> = BTreeMap::new();
    for (directory, tail) in rules {
        by_directory
            .entry(directory)
            .or_default()
            .push(Glob::new(tail)?);
    }
    let mut found = BTreeSet::new();
    for (directory, globs) in by_directory {
        let root = match directory.canonicalize() {
            Ok(root) => root,
            // Nothing can exist beneath what is not a directory either.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => {
                return Err(Error::Unresolved {
                    what: "glob search root",
                    path: directory.to_path_buf(),
                    source: error,
                });
            }
        };
        let mut candidates = Vec::new();
        walk_paths(&root, &mut candidates)?;
        for candidate in candidates {
            let relative = candidate
                .strip_prefix(&root)
                .map_err(|_error| Error::Escaped {
                    candidate: candidate.clone(),
                    root: root.clone(),
                })?;
            // The directory itself is the empty text.
            let text = if relative.as_os_str().is_empty() {
                String::new()
            } else {
                format!("/{}", glob::render(relative))
            };
            if globs.iter().any(|glob| glob.matches_text(&text)) {
                found.insert(match match_target(&candidate)? {
                    Target::Resolved(target) => target,
                    Target::Dangling(_) => candidate,
                });
            }
        }
    }
    Ok(found)
}

/// Resolve a glob match. Only a symbolic link whose target is missing
/// (`NotFound` on resolution, with the link itself present) is dangling;
/// every other resolution failure still fails the expansion.
fn match_target(candidate: &Path) -> Result<Target> {
    let error = match candidate.canonicalize() {
        Ok(path) => return Ok(Target::Resolved(path)),
        Err(error) => error,
    };
    if error.kind() == io::ErrorKind::NotFound
        && std::fs::symlink_metadata(candidate).is_ok_and(|metadata| metadata.is_symlink())
        && let Ok(link) = std::fs::read_link(candidate)
    {
        return Ok(Target::Dangling(link));
    }
    Err(Error::Unresolved {
        what: "glob match",
        path: candidate.to_path_buf(),
        source: error,
    })
}

/// The directory a rule's matches all lie beneath: the rule up to its first
/// wildcard, cut back to the last `/` before it. A rule with no wildcard is
/// its own prefix. A leading `!` is not part of the rule's path, as in
/// [`Glob::new`].
pub(crate) fn static_prefix(rule: &str) -> PathBuf {
    let rule = rule.strip_prefix('!').unwrap_or(rule);
    let wildcard = rule.find(['*', '?']).unwrap_or(rule.len());
    let literal = &rule[..wildcard];
    let prefix = match literal.rfind('/') {
        _ if wildcard == rule.len() => literal,
        Some(0) => "/",
        Some(index) => &literal[..index],
        None => "",
    };
    PathBuf::from(prefix)
}

fn existing_ancestor(path: &Path) -> Result<PathBuf> {
    let mut current = path.to_path_buf();
    while !current.exists() {
        if !current.pop() {
            return Err(Error::NoAncestor {
                what: "glob root",
                path: path.to_path_buf(),
            });
        }
    }
    Ok(current)
}

/// `root` itself and everything beneath it, each path once.
fn walk_paths(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    out.push(root.to_path_buf());
    walk_children(root, out)
}

/// Every path beneath `root` (not `root`), each once: a directory is pushed
/// by its parent's listing, never again when it is descended into.
fn walk_children(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !root.is_dir() {
        return Ok(());
    }
    let entries =
        std::fs::read_dir(root).map_err(|error| Error::io("read glob root", root, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("read an entry of glob root", root, error))?;
        let path = entry.path();
        out.push(path.clone());
        if entry
            .file_type()
            .map_err(|error| Error::io("inspect", &path, error))?
            .is_dir()
        {
            walk_children(&path, out)?;
        }
    }
    Ok(())
}

pub(crate) fn canonical_existing(path: &Path, what: &'static str) -> Result<PathBuf> {
    path.canonicalize().map_err(|error| Error::Unresolved {
        what,
        path: path.to_path_buf(),
        source: error,
    })
}
