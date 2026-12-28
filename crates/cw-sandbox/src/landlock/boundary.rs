//! Compiling an explicit boundary into grants.

#![expect(
    clippy::disallowed_methods,
    reason = "the boundary adapter: a write file is inspected without following it, so a link \
              standing in its place yields no grant"
)]

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

use super::carve;
use super::grant::{PathGrant, dedupe};
use crate::error::{Error, Result, absolute};
use crate::path::{create_write_root, physical};
use crate::rule;

/// An explicit confinement: the roots a child may read, the roots it may
/// also modify, and the paths inside them it must not read.
///
/// Every path is absolute; [`Boundary::grants`] refuses a relative one. The
/// read restrictions bind every grant
/// the ruleset carries, the caller's extra ones included: no grant reopens a
/// denied or excluded path.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Boundary {
    /// Directories (read as trees) or files the child may read and execute.
    /// An entry that does not exist grants nothing.
    pub read: Vec<PathBuf>,
    /// Directories beneath [`Self::read`] or a carved extra grant the child
    /// must not reach: the grants are compiled so each of them keeps no
    /// granted ancestor, which refuses listing them as well as reading what
    /// is inside. An absent entry is carved out the same way, so it stays
    /// unreachable when it is created after the child starts. A rule binds
    /// an inode and Landlock has no deny, so the ancestors are not granted
    /// and each of their allowed children is granted in its own right: the
    /// ancestors themselves therefore stop being listable. Naming a file in
    /// [`Self::read`] that sits inside a denied directory grants that one
    /// file and nothing else beside it. Naming a directory there re-allows
    /// that tree subject to nested denies and [`Self::read_exclusions`].
    /// See [`Self::write`] for when a write root keeps read access.
    pub read_denies: Vec<PathBuf>,
    /// Absolute glob rules, in the [`rule`] grammar, naming paths beneath
    /// [`Self::read`], [`Self::write`], [`Self::write_files`] or a carved
    /// extra grant the child must not read. The directory holding an
    /// excluded path stays listable, the path itself keeps no readable
    /// ancestor, and a read root at or beneath one is not granted.
    ///
    /// An exact or `<path>/**` rule is carved whether or not its path
    /// exists, so it holds for a name created after the child starts. A rule
    /// with a wildcard is carved at the paths it matches when the grants are
    /// compiled; a name it matches afterwards is not held, and
    /// [`Notice::ExclusionsHeldAtCompile`] reports that rule.
    ///
    /// A wildcard rule is split at the last `/` before its first wildcard.
    /// The directory before it is resolved to its physical path like every
    /// other path here, so a rule written through a symbolic link holds,
    /// and it is then walked as a path: a `*`, `?` or byte that is not
    /// UTF-8 in the resolved name is itself. Only the rest of the rule is
    /// matched as a glob, against each path below that directory. A
    /// directory that does not exist, or that would lie beneath a regular
    /// file, holds nothing to match. One that cannot be resolved for another
    /// reason, such as a link loop, refuses the boundary.
    pub read_exclusions: Vec<String>,
    /// Directories or files the child may also modify. A directory that does
    /// not exist yet is created, owner-only, when the grants are compiled:
    /// the grant names it, and a rule cannot bind to an inode that is not
    /// there. [`Compiled::resolved_write_roots`] records the path used for
    /// each entry, in the same order.
    ///
    /// The grant includes read rights, so the child can read what it writes.
    /// Where the root is at or above a [`Self::read_denies`] entry or a
    /// [`Self::read_exclusions`] path, that subtree is carved out of the read
    /// rights: it stays writable, and neither it nor a name created inside
    /// it afterwards is readable. A root inside one of them is granted write
    /// rights only, so the write never reopens what the read restriction
    /// withholds. A [`Self::read`] entry strictly inside a deny can restore
    /// read access to a write root at or beneath that entry. The write root
    /// stays write-only if a deny intervenes between the entry and the root,
    /// a deny or exclusion lies at or below the root, or an exclusion covers
    /// the root. A read entry inside a nested deny can itself restore access
    /// under the same conditions. [`Notice::WriteReadCarved`] reports when
    /// read rights are withheld. A root with no overlap is granted whole.
    ///
    /// A write root needs a [`Scope`](super::Scope) that confines writes;
    /// without one the child could write anywhere, and `Ruleset::new`
    /// refuses the grant. That is after the grants are compiled, which do
    /// not know the scope, so a missing root has been created by then.
    pub write: Vec<PathBuf>,
    /// Single files the child may modify, named one by one so the grant
    /// never reaches their parent directory. Unlike [`Self::write`], an
    /// entry that is absent, or that is anything other than a regular file,
    /// yields no grant instead of being created: these name files another
    /// owner maintains, and a link standing where one is expected would
    /// otherwise hand the child a writable grant on whatever it points at.
    ///
    /// A file at or inside a read deny or read exclusion is still writable
    /// but remains write-only unless a [`Self::read`] entry re-allows it
    /// under the conditions in [`Self::write`]. An intervening deny or a
    /// covering exclusion prevents that entry from restoring read access.
    ///
    /// It needs a scope that confines writes, as [`Self::write`] does.
    pub write_files: Vec<PathBuf>,
}

impl Boundary {
    /// Compile the grant list: the carved extra grants, the uncarved ones,
    /// then the boundary's own roots. The read denies and read exclusions
    /// are carved out of the carved extra grants as well as the roots.
    ///
    /// Check the rights first with [`super::Scope::require`]: this call can
    /// create a missing write root.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Relative`] for a relative path in the boundary or in
    /// `extra`, before anything is created. The errors of
    /// [`create_write_root`] for a write root, [`crate::Error::Glob`] and
    /// [`crate::Error::Unresolved`] for a read exclusion with a wildcard that
    /// cannot be translated or whose directory or match cannot be resolved,
    /// [`crate::Error::Unresolved`] also for a carved extra grant that does
    /// not resolve, before any write root is created, unless it was
    /// found by walking a directory and is gone, and
    /// [`crate::Error::Io`] when a directory that had to be walked cannot be
    /// read.
    pub fn grants(&self, extra: Extra<'_>) -> Result<Compiled> {
        self.require_absolute(extra)?;
        let mut notices = Vec::new();
        // A denied tree that does not exist yet is still carved out: its
        // ancestors get no grant, so a directory created there after the
        // child starts has no readable ancestor either.
        let denied: BTreeSet<PathBuf> =
            self.read_denies.iter().map(|path| physical(path)).collect();
        // Grants are a union, so the carved extra grants are narrowed here
        // too, or one above a denied tree would reopen it.
        let excluded = read_exclusion_paths(
            &self.read_exclusions,
            self.read
                .iter()
                .chain(&self.write)
                .chain(&self.write_files)
                .chain(extra.carved.iter().map(|grant| &grant.path)),
            &mut notices,
        )?;
        // A read root strictly inside a read deny is the boundary re-allowing
        // that one tree or file. Keep these candidates for the carve step.
        // An intervening deny, a covering exclusion or a restriction at or
        // below the write root prevents a candidate from restoring read.
        let reallowed: BTreeSet<PathBuf> = self
            .read
            .iter()
            .map(|root| physical(root))
            .filter(|root| {
                denied
                    .iter()
                    .any(|deny| root != deny && root.starts_with(deny))
            })
            .collect();
        let carved = resolve_carved(extra.carved)?;
        let mut grants = carve::carve_out_grants(carved, &denied, &excluded, &reallowed)?;
        grants.extend(extra.uncarved.iter().cloned());
        for root in &self.read {
            let Some(path) = existing_canonical(root) else {
                continue;
            };
            if excluded.iter().any(|excluded| path.starts_with(excluded)) {
                continue;
            }
            grants.extend(carve::carve_out_boundary(&path, &denied, &excluded)?);
        }
        let mut resolved_write_roots = Vec::with_capacity(self.write.len());
        for root in &self.write {
            // The same resolution a caller's check used, created without
            // following a link out of it: the rule binds the inode the check
            // decided on, so compiling the boundary cannot widen it.
            let path = create_write_root(root)?;
            note_carved_write(&path, &denied, &excluded, &reallowed, &mut notices);
            grants.extend(carve::carve_out_write(
                &path, &denied, &excluded, &reallowed,
            )?);
            resolved_write_roots.push(path);
        }
        for file in &self.write_files {
            let Some(path) = existing_canonical(file) else {
                continue;
            };
            // The name as given is inspected without following it, then the
            // canonical path is used for the rule: an alias inside the
            // boundary is resolved away, and one that stands for a directory
            // or a device is dropped.
            let Ok(metadata) = std::fs::symlink_metadata(file) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            note_carved_write(&path, &denied, &excluded, &reallowed, &mut notices);
            grants.extend(carve::carve_out_write(
                &path, &denied, &excluded, &reallowed,
            )?);
        }
        Ok(Compiled {
            grants: dedupe(grants),
            resolved_write_roots,
            notices,
        })
    }

    /// Refuse a relative path anywhere in the boundary or in `extra`. A
    /// relative deny or exclusion would match no physical path and be
    /// dropped without a word, and a relative root would be resolved against
    /// a working directory the crate does not read.
    fn require_absolute(&self, extra: Extra<'_>) -> Result<()> {
        let named = [
            ("read root", &self.read),
            ("read deny", &self.read_denies),
            ("write root", &self.write),
            ("write file", &self.write_files),
        ];
        for (what, paths) in named {
            for path in paths {
                absolute(what, path)?;
            }
        }
        for rule in &self.read_exclusions {
            absolute("read exclusion", Path::new(rule))?;
        }
        for grant in extra.carved.iter().chain(extra.uncarved) {
            absolute("extra grant", &grant.path)?;
        }
        Ok(())
    }
}

/// Grants a caller adds to a boundary's own. Which paths go in either list
/// is the caller's: this crate ships no list of system paths.
#[derive(Debug, Clone, Copy, Default)]
pub struct Extra<'a> {
    /// Grants narrowed by the boundary's read restrictions before they are
    /// added, like the boundary's own roots: the runtime and tool state a
    /// child needs, for example. Each is compiled at its physical path and
    /// must exist: an absent one is refused, unless it was found by walking
    /// a directory; such a grant then grants nothing.
    pub carved: &'a [PathGrant],
    /// Grants added as they are, after the carved ones. A grant here can
    /// reach a restricted path, so it belongs to paths the caller knows hold
    /// nothing restricted: the program itself, a device node.
    pub uncarved: &'a [PathGrant],
}

/// A boundary compiled into grants.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Compiled {
    /// The rules for the ruleset, in order, without repeats.
    pub grants: Vec<PathGrant>,
    /// The physical paths used for [`Boundary::write`], in input order,
    /// including repeats. [`Boundary::write_files`] contributes no entries.
    pub resolved_write_roots: Vec<PathBuf>,
    /// What the compilation could only partly hold, for the caller to log.
    pub notices: Vec<Notice>,
}

/// Something a compiled boundary holds less tightly than its fields read.
/// None of these is an error: each is how Landlock's grant-only model
/// expresses the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// A write path meets a read deny or a read exclusion. That subtree
    /// stays writable and is not granted read.
    WriteReadCarved {
        /// The write root or write file, canonical.
        path: PathBuf,
    },
    /// These read exclusions have a wildcard and are held for the paths they
    /// matched when the grants were compiled. A name they match that is
    /// created afterwards is not carved out.
    ExclusionsHeldAtCompile {
        /// The rules, as the boundary spelled them.
        rules: Vec<String>,
    },
}

impl fmt::Display for Notice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WriteReadCarved { path } => write!(
                formatter,
                "landlock write path `{}` overlaps a read deny or read exclusion; that subtree \
                 stays writable but is not granted read",
                path.display()
            ),
            Self::ExclusionsHeldAtCompile { rules } => write!(
                formatter,
                "landlock holds these read exclusions for the paths they match now; a name they \
                 match that is created afterwards is not carved out: {}",
                rules.join(" ")
            ),
        }
    }
}

/// A write grant includes read. Say so when that read is carved back out
/// because the path meets a read deny or a read exclusion.
fn note_carved_write(
    path: &Path,
    denied: &BTreeSet<PathBuf>,
    excluded: &BTreeSet<PathBuf>,
    reallowed: &BTreeSet<PathBuf>,
    notices: &mut Vec<Notice>,
) {
    if carve::write_read_is_carved(path, denied, excluded, reallowed) {
        notices.push(Notice::WriteReadCarved {
            path: path.to_path_buf(),
        });
    }
}

/// The paths the read exclusions name now: an exact or subtree rule's own
/// path, present or not, and every existing match of a wildcard rule that
/// can reach one of `granted`, which is every path the ruleset carves with
/// this set. A wildcard rule whose literal prefix, resolved to its physical
/// path, shares no line of descent with any of those paths carves nothing,
/// so its tree is not walked.
fn read_exclusion_paths<'a>(
    rules: &[String],
    granted: impl IntoIterator<Item = &'a PathBuf>,
    notices: &mut Vec<Notice>,
) -> Result<BTreeSet<PathBuf>> {
    let roots: Vec<PathBuf> = granted.into_iter().map(|root| physical(root)).collect();
    let mut excluded = BTreeSet::new();
    let mut asked = Vec::new();
    let mut wildcard = Vec::new();
    for rule in rules {
        let body = rule.strip_suffix("/**").unwrap_or(rule);
        if body.contains(['*', '?']) {
            // `Boundary::grants` refused a relative rule, so the rule starts
            // with `/` and there is a `/` before its first wildcard.
            let literal = &rule[..rule.find(['*', '?']).unwrap_or(rule.len())];
            let slash = literal.rfind('/').unwrap_or(0);
            // The roots are physical, so the rule's directory is resolved
            // too: a rule written through a symbolic link names the same
            // tree. From here the directory is a path, never glob text
            // again, so its name cannot be reread as a wildcard and keeps
            // every byte. Only the tail is matched as a glob.
            let directory = physical(Path::new(if slash == 0 { "/" } else { &rule[..slash] }));
            if roots
                .iter()
                .any(|root| root.starts_with(&directory) || directory.starts_with(root))
            {
                wildcard.push((directory, rule[slash..].to_owned()));
                asked.push(rule.clone());
            }
        } else {
            excluded.insert(physical(Path::new(body)));
        }
    }
    if wildcard.is_empty() {
        return Ok(excluded);
    }
    excluded.extend(rule::expand_beneath(&wildcard)?);
    // The notice names each rule as the caller wrote it.
    notices.push(Notice::ExclusionsHeldAtCompile { rules: asked });
    Ok(excluded)
}

/// Each carved grant at its physical path, since carving compares paths. One
/// the caller named must resolve; an enumerated one that has vanished grants
/// nothing.
fn resolve_carved(grants: &[PathGrant]) -> Result<Vec<PathGrant>> {
    let mut resolved = Vec::with_capacity(grants.len());
    for grant in grants {
        match grant.path.canonicalize() {
            Ok(path) => resolved.push(PathGrant {
                path,
                ..grant.clone()
            }),
            Err(error) if grant.allow_vanished && error.kind() == std::io::ErrorKind::NotFound => {}
            Err(source) => {
                return Err(Error::Unresolved {
                    what: "carved grant",
                    path: grant.path.clone(),
                    source,
                });
            }
        }
    }
    Ok(resolved)
}

/// A read root that is absent grants nothing, and creating it would be a
/// write the grant never made.
fn existing_canonical(path: &Path) -> Option<PathBuf> {
    path.canonicalize().ok()
}
