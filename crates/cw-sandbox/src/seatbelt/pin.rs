//! The pins that keep a denied path from being carried away.
//!
//! Seatbelt matches path names, and a rename is checked against the entry
//! that moves, never against what is inside it. Without a pin a process
//! could move a writable directory that holds a denied path aside, rewrite
//! the path under its new name, and move the directory back. A `literal`
//! write deny on each writable directory above a denied path stops the
//! move, and leaves the names beneath it to their own rules.

use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::filter::{escape, glob_deny_matcher, rule_anchor, text};
use crate::error::{Error, Result, absolute};
use crate::path::physical;

/// What [`pins`] found.
pub(super) struct Pins {
    /// The entries to deny writes to, in order.
    pub(super) entries: BTreeSet<PathBuf>,
    /// The directories that could not be listed and were skipped.
    pub(super) unlisted: Vec<PathBuf>,
}

/// One glob deny, searched for existing matches.
struct Glob {
    root: PathBuf,
    regex: Regex,
    denies_write: bool,
}

/// The writable entries above each path `read` or `modify` denies.
///
/// Writable means beneath a positive `modify` rule, or strictly beneath the
/// physical location of one of `scratch_roots`.
///
/// A glob deny is anchored at the directory above its first wildcard, but
/// its regex reaches entries at any depth below that, so pinning the
/// anchor's ancestors alone would leave a directory holding a match free to
/// move. Each match that exists now is found, and its writable ancestors up
/// to the anchor are pinned too. A name created later gets no pin. A read
/// deny pins the same ancestors, so a read-denied match cannot be carried
/// out of its deny inside what holds it. The match itself is not pinned
/// here, since a pin would deny writing it: the read-deny clause refuses
/// its rename instead.
pub(super) fn pins(read: &[String], modify: &[String], scratch_roots: &[PathBuf]) -> Result<Pins> {
    let writable: Vec<(PathBuf, bool)> = modify
        .iter()
        .filter(|rule| !rule.starts_with('!'))
        .map(|rule| rule_anchor("write rule", rule))
        .collect::<Result<_>>()?;
    // Resolved like every other path of the profile. The entries they are
    // compared with are physical, so a root spelled through a link would
    // match nothing and its pins would be dropped without a word. A set,
    // since two spellings of one root resolve to one directory.
    let scratch_roots: BTreeSet<PathBuf> = scratch_roots
        .iter()
        .map(|root| absolute("scratch root", root).map(|()| physical(root)))
        .collect::<Result<_>>()?;
    let is_writable = |entry: &Path| {
        writable
            .iter()
            .any(|(root, matched)| entry.starts_with(root) && (*matched || entry != root))
            || scratch_roots
                .iter()
                .any(|scratch| entry.starts_with(scratch) && entry != scratch)
    };
    let denies = modify
        .iter()
        .filter_map(|rule| rule.strip_prefix('!'))
        .map(|rule| (rule, true))
        .chain(
            read.iter()
                .filter_map(|rule| rule.strip_prefix('!'))
                .map(|rule| (rule, false)),
        );
    let mut found = Pins {
        entries: BTreeSet::new(),
        unlisted: Vec::new(),
    };
    let mut globs: Vec<Glob> = Vec::new();
    // Each search root is walked once, however many globs share it.
    let mut globs_by_search_root: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
    for (denied, denies_write) in denies {
        let (root, matched) = rule_anchor("deny rule", denied)?;
        for entry in root.ancestors().skip(usize::from(matched)) {
            if is_writable(entry) && entry.symlink_metadata().is_ok() {
                found.entries.insert(entry.to_path_buf());
            }
        }
        let Some(regex) = glob_deny_matcher(denied)? else {
            continue;
        };
        // Only a match under a writable directory can be moved, so search
        // the glob's root when it is writable and otherwise only the
        // positive `modify` roots and the scratch roots at or beneath it.
        let search_roots: BTreeSet<PathBuf> = if is_writable(&root) {
            std::iter::once(root.clone()).collect()
        } else {
            writable
                .iter()
                .map(|(writable_root, _)| writable_root)
                .chain(&scratch_roots)
                .filter(|writable_root| writable_root.starts_with(&root))
                .cloned()
                .collect()
        };
        for search_root in search_roots {
            globs_by_search_root
                .entry(search_root)
                .or_default()
                .push(globs.len());
        }
        globs.push(Glob {
            root,
            regex,
            denies_write,
        });
    }
    for (search_root, indices) in globs_by_search_root {
        let mut entries = Vec::new();
        collect_entries(&search_root, &mut entries, &mut found.unlisted)?;
        for path in entries {
            let rendered = path.to_string_lossy();
            for glob in indices.iter().filter_map(|index| globs.get(*index)) {
                if !glob.regex.is_match(&rendered) {
                    continue;
                }
                for entry in path.ancestors().skip(1) {
                    if entry == glob.root {
                        break;
                    }
                    // A write deny already covers an ancestor its own regex
                    // matches; a read deny does not stop that ancestor's
                    // rename.
                    if glob.denies_write && glob.regex.is_match(&entry.to_string_lossy()) {
                        continue;
                    }
                    if is_writable(entry) {
                        found.entries.insert(entry.to_path_buf());
                    }
                }
            }
        }
    }
    Ok(found)
}

/// The write denies that hold each existing directory above `paths`, which
/// are physical, so that each keeps the name its clause is written for.
///
/// A mask or a read boundary is not told what the profile grants, so every
/// ancestor but the filesystem root is pinned, writable or not: the clause
/// changes nothing for one that nothing grants. It covers the directory
/// entry itself, and names beneath it keep the answer of their own rules.
pub(super) fn holder_pins(paths: &[String]) -> Result<String> {
    let holders: BTreeSet<&Path> = paths
        .iter()
        .flat_map(|path| Path::new(path).ancestors().skip(1))
        .filter(|entry| entry.parent().is_some() && entry.symlink_metadata().is_ok())
        .collect();
    let mut clauses = String::new();
    for holder in holders {
        clauses.push_str(&format!(
            "(deny file-write* (literal \"{}\"))\n",
            escape(text("pinned directory", holder)?)
        ));
    }
    Ok(clauses)
}

/// Append every existing entry strictly beneath `dir`. Links are not
/// followed: Seatbelt checks the physical path a write lands on, which is
/// the walked one only for an entry that is not a link. A directory that
/// may not be listed is skipped and recorded in `unlisted`; any other
/// failure to list is an error.
fn collect_entries(dir: &Path, out: &mut Vec<PathBuf>, unlisted: &mut Vec<PathBuf>) -> Result<()> {
    let failed = |error| Error::io("list for glob denies", dir, error);
    let entries = match dir.read_dir() {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(());
        }
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            unlisted.push(dir.to_path_buf());
            return Ok(());
        }
        Err(error) => return Err(failed(error)),
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
                unlisted.push(dir.to_path_buf());
                return Ok(());
            }
            Err(error) => return Err(failed(error)),
        };
        let path = entry.path();
        out.push(path.clone());
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            collect_entries(&path, out, unlisted)?;
        }
    }
    Ok(())
}
