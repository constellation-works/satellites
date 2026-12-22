//! Carving read and write restrictions out of Landlock grants.
//!
//! Landlock has no deny: a rule grants rights on an inode and everything
//! beneath it. A path is withheld by not granting any of its ancestors and
//! granting each of their other children instead.

#![expect(
    clippy::disallowed_methods,
    reason = "the carve-out adapter: it lists granted directories of any owner to grant \
              their children, which cw-fs, built for owner-only files, refuses to do"
)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::grant::{Grant, PathGrant};
use crate::error::{Error, Result, absolute};
use crate::path::physical;

/// Grant `root` for reading while leaving every path in `denied` without a
/// readable ancestor.
///
/// The directory holding a denied path is granted list-only and each of its
/// other children is granted in its own right, found by walking it. That
/// suits a denied file beside readable siblings, where the directory still
/// has to be listable. `root` and each denied path are resolved first, as
/// [`Boundary::grants`](super::Boundary::grants) resolves them, so either may
/// be spelled through a link. A denied path need not exist.
///
/// # Errors
///
/// [`Error::Relative`] for a path that is not absolute;
/// [`Error::Unresolved`] when `root` does not resolve; [`Error::Io`] when an
/// entry of a directory that had to be walked cannot be read. A directory
/// that cannot be opened at all yields no grant.
pub fn carve_out(root: &Path, denied: &BTreeSet<PathBuf>) -> Result<Vec<PathGrant>> {
    absolute("read root", root)?;
    for path in denied {
        absolute("read deny", path)?;
    }
    let root = root.canonicalize().map_err(|source| Error::Unresolved {
        what: "carved root",
        path: root.to_path_buf(),
        source,
    })?;
    let denied = denied.iter().map(|path| physical(path)).collect();
    carve_resolved(&root, &denied)
}

/// [`carve_out`] for paths already resolved.
fn carve_resolved(root: &Path, denied: &BTreeSet<PathBuf>) -> Result<Vec<PathGrant>> {
    carve_out_beneath(root, denied, &mut BTreeSet::new())
}

/// Grant `root` while leaving every denied path beneath it with no grant at
/// all, not even a listable ancestor.
///
/// [`carve_out`] leaves the directory holding a denied path granted
/// list-only, which is right for a denied file beside readable siblings. A
/// denied directory needs more, because Landlock rights apply down the whole
/// hierarchy: a list-only ancestor would let the child enumerate the denied
/// directory's contents, which for a directory of credentials is most of the
/// disclosure. Here every allowed child is granted in its own right and no
/// ancestor of a denied path is granted anything, so listing it is refused
/// too. The cost is that the ancestors themselves stop being listable; naming
/// a file inside a denied directory as its own read root is how the one entry
/// a child is entitled to is granted back.
pub(super) fn carve_out_unlistable(
    root: &Path,
    denied: &BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    carve_out_unlistable_in(root, denied, &mut BTreeSet::new())
}

fn carve_out_unlistable_in(
    root: &Path,
    denied: &BTreeSet<PathBuf>,
    walked: &mut BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    if denied.contains(root) {
        return Ok(Vec::new());
    }
    if !denied.iter().any(|path| path.starts_with(root)) {
        return Ok(vec![whole_path_grant(root)]);
    }
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    if !enter_dir(walked, root) {
        return Ok(Vec::new());
    }
    let mut grants = Vec::new();
    for child in children_under(root, root)? {
        grants.extend(
            carve_out_unlistable_in(&child, denied, walked)?
                .into_iter()
                .map(PathGrant::enumerated),
        );
    }
    Ok(grants)
}

/// Grant `root` for an explicit boundary: every `unlistable` path keeps no
/// granted ancestor ([`carve_out_unlistable`]), and every `listable` path
/// keeps a list-only one ([`carve_out`]).
///
/// The two answer different needs. `unlistable` holds trees whose names are
/// part of what is protected. `listable` holds paths whose containing
/// directories must stay listable. With no `listable` path this is exactly
/// [`carve_out_unlistable`].
pub(super) fn carve_out_boundary(
    root: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    carve_out_boundary_in(root, unlistable, listable, &mut BTreeSet::new())
}

fn carve_out_boundary_in(
    root: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
    walked: &mut BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    if listable.is_empty() {
        return carve_out_unlistable(root, unlistable);
    }
    if unlistable.contains(root) || listable.contains(root) {
        return Ok(Vec::new());
    }
    if !unlistable.iter().any(|path| path.starts_with(root)) {
        return carve_resolved(root, listable);
    }
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    if !enter_dir(walked, root) {
        return Ok(Vec::new());
    }
    let mut grants = Vec::new();
    for child in children_under(root, root)? {
        grants.extend(
            carve_out_boundary_in(&child, unlistable, listable, walked)?
                .into_iter()
                .map(PathGrant::enumerated),
        );
    }
    Ok(grants)
}

/// Narrow grants compiled without the boundary's restrictions, so none of
/// them reaches a path in `unlistable` or `listable` for reading.
///
/// Landlock grants are a union, so an extra grant on a tree above a read deny
/// would hand back what [`carve_out_boundary`] withheld from the boundary's
/// own roots. A read grant at or inside a restriction is dropped, a read tree
/// above one is carved like a boundary root, and a list-only grant above an
/// `unlistable` path is dropped as well because listing reaches the whole
/// hierarchy beneath it; its allowed children already carry their own grants.
///
/// Write-only grants carry no read right and stay as given. Read-write grants
/// keep their write rights and are carved like a boundary write root (see
/// [`carve_out_write`]): inside a restriction they downgrade to write-only
/// unless inside a `reallowed` island, and a read-write directory above a
/// restriction is walked so only unrestricted children keep read rights.
pub(super) fn carve_out_grants(
    grants: Vec<PathGrant>,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
    reallowed: &BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    let mut carved = Vec::new();
    for grant in grants {
        if !overlaps_read_restriction(&grant.path, unlistable, listable) {
            carved.push(grant);
            continue;
        }
        match grant.grant {
            Grant::WriteOnlyTree | Grant::WriteOnlyFile => carved.push(grant),
            Grant::WriteTree => {
                if reallowed_write_island(&grant.path, unlistable, listable, reallowed) {
                    carved.push(grant);
                } else if contained_in_read_restriction(&grant.path, unlistable, listable)
                    || !grant.path.is_dir()
                {
                    carved.push(PathGrant {
                        grant: Grant::WriteOnlyTree,
                        ..grant
                    });
                } else {
                    let allow_vanished = grant.allow_vanished;
                    let narrowed = carve_out_write(&grant.path, unlistable, listable, reallowed)?;
                    carved.extend(narrowed.into_iter().map(|narrow| {
                        if allow_vanished {
                            narrow.enumerated()
                        } else {
                            narrow
                        }
                    }));
                }
            }
            Grant::WriteFile => {
                let narrowed_grant =
                    if reallowed_write_island(&grant.path, unlistable, listable, reallowed) {
                        Grant::WriteFile
                    } else {
                        Grant::WriteOnlyFile
                    };
                carved.push(PathGrant {
                    grant: narrowed_grant,
                    ..grant
                });
            }
            Grant::ReadTree => {
                if !contained_in_read_restriction(&grant.path, unlistable, listable) {
                    carved.extend(carve_out_boundary(&grant.path, unlistable, listable)?);
                }
            }
            Grant::ListOnly => {
                if !contained_in_read_restriction(&grant.path, unlistable, listable)
                    && !covers_restriction(&grant.path, unlistable)
                {
                    carved.push(grant);
                }
            }
            Grant::ReadFile => {}
        }
    }
    Ok(carved)
}

/// Grant `root` writable without a readable ancestor over any path in
/// `unlistable` or `listable`.
///
/// A read-write directory grant includes read rights and applies to
/// everything beneath the directory, so a write root at, above or inside a
/// read restriction would undo the read carve. Such a root is granted write
/// rights only. Each child that does not meet a restriction is granted
/// read-write in its own right. A
/// restriction that does not exist yet still removes read from its
/// ancestors, so a name created there after spawn is not readable either.
/// Write rights cannot be taken back from a descendant once an ancestor has
/// them: the excluded subtree stays writable.
///
/// `reallowed` holds the read roots the boundary names strictly inside an
/// `unlistable` path. A write root at or beneath one of them is already
/// readable through that read root, unless a restriction lies between them or
/// beneath the write root, so only an unrestricted one is granted read-write
/// whole.
pub(super) fn carve_out_write(
    root: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
    reallowed: &BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    // The one write root a restriction does not withhold read from is one the
    // boundary re-allows for reading by name: a read root strictly inside a
    // read deny. Any other write root inside a restriction stays write-only,
    // or its grant would reopen what the read restriction withholds.
    if reallowed_write_island(root, unlistable, listable, reallowed) {
        return Ok(vec![whole_write_grant(root)]);
    }
    carve_out_write_in(root, unlistable, listable, &mut BTreeSet::new())
}

/// Whether compiling `path` has to withhold read because it meets a
/// restriction. A write root inside an unrestricted part of a read root the
/// boundary re-allows does not.
pub(super) fn write_read_is_carved(
    path: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
    reallowed: &BTreeSet<PathBuf>,
) -> bool {
    overlaps_read_restriction(path, unlistable, listable)
        && !reallowed_write_island(path, unlistable, listable, reallowed)
}

/// `path` is at or beneath a `reallowed` read root with no restriction at
/// or beneath `path`, no `listable` path covering `path`, and no intervening
/// `unlistable` deny between that read root and `path`.
///
/// An `unlistable` deny strictly above the read root does not disqualify
/// `path`: `Boundary::grants` selects only read roots strictly inside a
/// deny, so that outer deny is part of every successful named read island.
/// An intervening deny sits at or beneath the read root and at or above
/// `path`, so a narrower re-allowed root inside a nested deny still
/// qualifies. A `listable` path covering `path` (at or above it) rules out
/// every re-allowed root, because a `listable` exclusion suppresses any
/// read root at or beneath it (see `Boundary::grants`).
fn reallowed_write_island(
    path: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
    reallowed: &BTreeSet<PathBuf>,
) -> bool {
    if covers_restriction(path, unlistable) || covers_restriction(path, listable) {
        return false;
    }
    if restriction_contains(path, listable) {
        return false;
    }
    reallowed.iter().any(|root| {
        path.starts_with(root)
            && !unlistable
                .iter()
                .any(|deny| deny.starts_with(root) && path.starts_with(deny))
    })
}

fn covers_restriction(path: &Path, restrictions: &BTreeSet<PathBuf>) -> bool {
    restrictions
        .iter()
        .any(|restriction| restriction == path || restriction.starts_with(path))
}

fn carve_out_write_in(
    root: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
    walked: &mut BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    if !overlaps_read_restriction(root, unlistable, listable) {
        return Ok(vec![whole_write_grant(root)]);
    }
    // Inside a restriction, or a file that cannot hold a descendant: one
    // write-only rule. Walking further would only risk a read-write grant
    // on something the restriction already covers.
    if contained_in_read_restriction(root, unlistable, listable) || !root.is_dir() {
        return Ok(vec![write_only_grant(root)]);
    }
    if !enter_dir(walked, root) {
        return Ok(Vec::new());
    }
    let mut grants = vec![PathGrant::write_only_tree(root.to_path_buf())];
    for child in children_under(root, root)? {
        grants.extend(
            carve_out_write_in(&child, unlistable, listable, walked)?
                .into_iter()
                .map(PathGrant::enumerated),
        );
    }
    Ok(grants)
}

/// Whether granting read on `path` would expose a restriction, or `path` is
/// itself inside one.
pub(super) fn overlaps_read_restriction(
    path: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
) -> bool {
    restriction_meets(path, unlistable) || restriction_meets(path, listable)
}

fn contained_in_read_restriction(
    path: &Path,
    unlistable: &BTreeSet<PathBuf>,
    listable: &BTreeSet<PathBuf>,
) -> bool {
    restriction_contains(path, unlistable) || restriction_contains(path, listable)
}

fn restriction_meets(path: &Path, restrictions: &BTreeSet<PathBuf>) -> bool {
    restrictions
        .iter()
        .any(|restriction| path.starts_with(restriction) || restriction.starts_with(path))
}

fn restriction_contains(path: &Path, restrictions: &BTreeSet<PathBuf>) -> bool {
    restrictions
        .iter()
        .any(|restriction| path == restriction || path.starts_with(restriction))
}

fn whole_write_grant(path: &Path) -> PathGrant {
    if path.is_dir() {
        PathGrant::write_tree(path.to_path_buf())
    } else {
        PathGrant::write_file(path.to_path_buf())
    }
}

fn write_only_grant(path: &Path) -> PathGrant {
    if path.is_dir() {
        PathGrant::write_only_tree(path.to_path_buf())
    } else {
        PathGrant::write_only_file(path.to_path_buf())
    }
}

/// Grant `root` while leaving every denied path beneath it without a readable ancestor.
fn carve_out_beneath(
    root: &Path,
    denied: &BTreeSet<PathBuf>,
    walked: &mut BTreeSet<PathBuf>,
) -> Result<Vec<PathGrant>> {
    if denied.contains(root) {
        return Ok(Vec::new());
    }
    if !denied.iter().any(|path| path.starts_with(root)) {
        return Ok(vec![whole_path_grant(root)]);
    }
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    if !enter_dir(walked, root) {
        return Ok(Vec::new());
    }

    let mut grants = vec![PathGrant::list_only(root.to_path_buf())];
    for child in children_under(root, root)? {
        grants.extend(
            carve_out_beneath(&child, denied, walked)?
                .into_iter()
                .map(PathGrant::enumerated),
        );
    }
    Ok(grants)
}

fn whole_path_grant(path: &Path) -> PathGrant {
    if path.is_dir() {
        PathGrant::read_tree(path.to_path_buf())
    } else {
        PathGrant::read_file(path.to_path_buf())
    }
}

/// Canonical children of `dir`, dropping any entry that resolves outside
/// `boundary`. A symlink pointing outside the confined root must not smuggle
/// that path into the ruleset; access is decided at the resolved location.
///
/// A directory symlink is returned as its canonical target. That target may
/// be `dir` itself (`loop -> .`) or another directory this walk has already
/// entered, and the canonical path does not grow, so the kernel `ELOOP`
/// limit never stops the walk. Recursive callers bound that with
/// [`enter_dir`]: the first visit grants the target, and a later alias of
/// the same directory is not entered again.
///
/// This runs during Landlock grant compilation and avoids per-entry syscalls:
/// `dir` is already canonical, which makes a
/// non-symlink child canonical by construction, and the entry kind comes from
/// the directory read itself. Only a symlink pays for full resolution.
///
/// An unreadable directory yields nothing rather than failing the whole
/// compilation: the child could not have read it either.
fn children_under(boundary: &Path, dir: &Path) -> Result<Vec<PathBuf>> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(Vec::new());
    };
    let mut children = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| Error::io("read landlock path", dir, error))?;
        let symlinked = entry.file_type().is_ok_and(|kind| kind.is_symlink());
        let path = if symlinked {
            let Ok(resolved) = entry.path().canonicalize() else {
                continue;
            };
            resolved
        } else {
            entry.path()
        };
        if path.starts_with(boundary) {
            children.push(path);
        }
    }
    Ok(children)
}

/// Whether `dir` is new to this walk.
///
/// Keys are the canonical paths [`children_under`] already returns. A second
/// sighting is an alias (or a cycle back to one), not a new tree: its
/// children were listed on the first visit, which is what keeps an in-bound
/// alias's grants while a cycle terminates.
fn enter_dir(walked: &mut BTreeSet<PathBuf>, dir: &Path) -> bool {
    walked.insert(dir.to_path_buf())
}
