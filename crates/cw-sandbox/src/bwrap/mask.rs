//! Paths hidden from a Bubblewrap child.
//!
//! A mask puts a read-only stand-in over a directory and `/dev/null` over a
//! file. A hide puts an empty private filesystem over a directory. Both
//! are written after every other mount of the plan, so no earlier grant or
//! alias bind shows the path again, and both refuse a plan in which the
//! child would still reach the path some other way: through a bind the
//! plan itself makes, or through another mount the host view carries.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::mount::Mounts;
use super::text;
use crate::error::{Error, Result};
use crate::path::below;
use crate::rule::canonical_existing;

/// Paths a confined child must not read or write: directories, each
/// replaced by one read-only stand-in directory, and single files, each
/// replaced by `/dev/null`.
///
/// The stand-in and every directory must exist before the plan is written:
/// Bubblewrap cannot mount over a path the host view does not hold. A
/// Bubblewrap mount cannot be undone by a process without capabilities, and a nested
/// user namespace receives it locked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    /// The directory the child sees in place of each of `targets`.
    pub sentinel: PathBuf,
    /// The directories hidden from the child.
    pub targets: Vec<PathBuf>,
    /// The single files hidden from the child. One that does not exist is
    /// skipped, with no error and no report: nothing is mounted there, and a
    /// file created at that path later is not hidden. A caller that needs
    /// it hidden creates it first, or masks the directory that holds it.
    pub files: Vec<PathBuf>,
}

pub(super) fn append(out: &mut Vec<String>, mask: &Mask, mounts: &Mounts) -> Result<()> {
    let sentinel = canonical_existing(&mask.sentinel, "mask stand-in")?;
    if !sentinel.is_dir() {
        return Err(refused(&sentinel, "the stand-in is not a directory"));
    }
    let mut masked_dirs = Vec::new();
    let mut targets = Vec::new();
    for target in &mask.targets {
        let target = canonical_existing(target, "masked directory")?;
        if !target.is_dir() {
            return Err(refused(&target, "it is not a directory"));
        }
        if sentinel.starts_with(&target) || target.starts_with(&sentinel) {
            return Err(refused(
                &target,
                format!("the stand-in `{}` overlaps it", sentinel.display()),
            ));
        }
        // Only the topmost directories are mounted: the read-only stand-in
        // holds no place to mount another beneath it. Each one above has
        // already passed every check, and `starts_with` compares whole
        // components.
        if !masked_dirs.iter().any(|dir| target.starts_with(dir)) {
            masked_dirs.retain(|dir: &PathBuf| !dir.starts_with(&target));
            masked_dirs.push(target.clone());
        }
        targets.push(target);
    }
    // Checked once every listed directory is known: a path inside one is
    // hidden with all of it.
    for target in &targets {
        refuse_alias(out, mounts, target, enclosing(&masked_dirs, target))?;
    }
    for dir in &masked_dirs {
        out.extend([
            "--ro-bind".to_owned(),
            text("mask stand-in", &sentinel)?.to_owned(),
            text("masked directory", dir)?.to_owned(),
        ]);
    }
    for file in &mask.files {
        let Some(file) = canonical_file(file)? else {
            continue;
        };
        refuse_alias(out, mounts, &file, enclosing(&masked_dirs, &file))?;
        // A file inside a masked directory is already hidden, and its
        // mount point is gone once the stand-in covers its parent.
        if masked_dirs.iter().any(|dir| file.starts_with(dir)) {
            continue;
        }
        // `--dev-bind`, not `--ro-bind`: Bubblewrap mounts a plain bind
        // `nodev`, and opening a device node on a `nodev` mount fails with
        // `EACCES`, so the file would refuse to open instead of reading
        // empty.
        out.extend([
            "--dev-bind".to_owned(),
            "/dev/null".to_owned(),
            text("masked file", &file)?.to_owned(),
        ]);
    }
    Ok(())
}

/// Put an empty filesystem over each directory and `/dev/null` over each
/// file, and return the paths that do not resolve. Those are skipped: what
/// this user cannot reach, a child running as this user cannot either.
pub(super) fn hide(
    out: &mut Vec<String>,
    host_end: usize,
    paths: &[PathBuf],
    mounts: &Mounts,
) -> Result<Vec<PathBuf>> {
    let mut skipped = Vec::new();
    // Whether each path to hide is a directory.
    let mut targets = BTreeMap::new();
    for path in paths {
        let Ok(canonical) = path.canonicalize() else {
            skipped.push(path.clone());
            continue;
        };
        let directory = canonical.is_dir();
        if !directory && !canonical.is_file() {
            return Err(refused(
                &canonical,
                "it is neither a directory nor a regular file",
            ));
        }
        targets.insert(canonical, directory);
    }
    // The map yields a directory before anything beneath it.
    let mut hidden_dirs: Vec<PathBuf> = Vec::new();
    for (target, directory) in targets {
        if let Some(granted) = granted_inside(out, host_end, &target) {
            return Err(refused(
                &target,
                format!(
                    "the plan grants `{}` inside it, which hiding it would hide too",
                    granted.display()
                ),
            ));
        }
        refuse_alias(out, mounts, &target, enclosing(&hidden_dirs, &target))?;
        // An empty filesystem over a directory already hides what is beneath
        // it, and a mount there would create the name it hides.
        if hidden_dirs.iter().any(|dir| target.starts_with(dir)) {
            continue;
        }
        let name = text("hidden path", &target)?.to_owned();
        if directory {
            out.extend(["--tmpfs".to_owned(), name]);
            hidden_dirs.push(target);
        } else {
            out.extend(["--ro-bind".to_owned(), "/dev/null".to_owned(), name]);
        }
    }
    Ok(skipped)
}

/// A bind the plan itself makes from one path to another whose source
/// holds `target` or lies inside it.
pub(super) fn plan_alias(args: &[String], target: &Path) -> Option<PathBuf> {
    args.windows(3)
        .filter(|triple| matches!(triple[0].as_str(), "--bind" | "--ro-bind"))
        .filter(|triple| triple[1] != triple[2])
        .find_map(|triple| {
            let source = Path::new(&triple[1]);
            let destination = Path::new(&triple[2]);
            if let Ok(rest) = target.strip_prefix(source) {
                Some(below(destination, rest))
            } else if source.starts_with(target) {
                Some(destination.to_path_buf())
            } else {
                None
            }
        })
}

/// The directory of `dirs` that `path` is in, or `path` itself.
fn enclosing<'a>(dirs: &'a [PathBuf], path: &'a Path) -> &'a Path {
    dirs.iter()
        .find(|dir| path.starts_with(dir))
        .map_or(path, PathBuf::as_path)
}

fn refuse_alias(args: &[String], mounts: &Mounts, target: &Path, hidden: &Path) -> Result<()> {
    let alias = match plan_alias(args, target) {
        Some(alias) => Some(alias),
        None => mounts.alias_within(target, hidden)?,
    };
    match alias {
        Some(alias) => Err(refused(
            target,
            format!("the sandbox would also reach it at `{}`", alias.display()),
        )),
        None => Ok(()),
    }
}

/// A path the plan binds onto itself, writable or read-only, that lies at
/// or inside `target`. Hiding the target would hide it from the child.
/// Binds before `host_end` are the host view's own, not a caller's grant,
/// so they do not count: hiding a top-level host directory hides the
/// host view's bind of it, which is the point.
fn granted_inside(args: &[String], host_end: usize, target: &Path) -> Option<PathBuf> {
    args[host_end.min(args.len())..]
        .windows(3)
        .filter(|triple| matches!(triple[0].as_str(), "--bind" | "--ro-bind"))
        .filter(|triple| triple[1] == triple[2] && triple[1] != "/")
        .map(|triple| PathBuf::from(&triple[1]))
        .find(|path| path.starts_with(target))
}

/// The physical path of a masked file, or `None` when nothing exists there
/// to hide. Anything but a regular file refuses the plan, because
/// `/dev/null` cannot stand in for it.
fn canonical_file(file: &Path) -> Result<Option<PathBuf>> {
    let canonical = match file.canonicalize() {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(Error::Unresolved {
                what: "masked file",
                path: file.to_path_buf(),
                source: error,
            });
        }
    };
    if !canonical.is_file() {
        return Err(refused(&canonical, "it is not a regular file"));
    }
    Ok(Some(canonical))
}

fn refused(path: &Path, reason: impl Into<String>) -> Error {
    Error::Mask {
        path: path.to_path_buf(),
        reason: reason.into(),
    }
}
