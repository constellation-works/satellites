//! Narrow write grants, and the paths they need on disk.
//!
//! A positive rule nested under an earlier deny re-allows one file or one
//! subtree. Bubblewrap can bind it only if its path exists, so an absent
//! one would silently stay under the read-only mount around it. The grant
//! set is read off the same rule list the plan mounts, so the two cannot
//! disagree, and creating a granted path grants nothing the list did not.

use std::fmt;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Component, Path, PathBuf};

use super::descriptor::open;
use super::rule::{exact_or_subtree_root, is_narrow_reallow};
use crate::error::{Error, Result};
use crate::path::create_private_dir;
use crate::rule::List;

/// What a granted path must be for Bubblewrap to bind it. It comes from
/// the rule's form, never from the path's name: an exact rule names one
/// file, and `<root>/**` a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorKind {
    /// One file.
    File,
    /// A directory and everything beneath it.
    Directory,
}

/// One narrow write grant, with the path that must exist for it to become
/// a mount.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGrant {
    /// The rule, exactly as the list spells it.
    pub rule: String,
    /// The path that must exist.
    pub anchor: PathBuf,
    /// What that path must be.
    pub kind: AnchorKind,
}

/// A grant the rules express and the plan cannot mount. It carries the path
/// and the rule, so a refused write can be explained without reading the
/// arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsatisfied {
    /// The rule that grants the path.
    pub rule: String,
    /// The path that would have to exist.
    pub anchor: PathBuf,
    /// Why it was not mounted.
    pub reason: String,
}

impl fmt::Display for Unsatisfied {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "write grant `{}` (rule `{}`) was not applied: {}",
            self.anchor.display(),
            self.rule,
            self.reason
        )
    }
}

/// What [`prepare_write_grants`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prepared {
    /// The paths this call created, in rule order.
    pub created: Vec<PathBuf>,
    /// The grants whose path is absent and lies outside the preparation
    /// root, where creating it is not this call's to do.
    pub unsatisfied: Vec<Unsatisfied>,
}

/// Every narrow write grant in `modify`: each positive rule with no
/// wildcard, or one trailing `/**`, that lies strictly beneath the path of
/// an earlier such deny, and that the list as a whole still allows.
///
/// A later deny that covers the path shadows the grant, and it is left out.
/// A broad writable root is not a grant: it must exist for the plan to be
/// written at all.
///
/// # Errors
///
/// [`Error::Glob`] for a rule that cannot be compiled.
pub fn write_grants(modify: &[String]) -> Result<Vec<WriteGrant>> {
    let list = List::compile(modify)?;
    let mut grants = Vec::new();
    for (index, rule) in modify.iter().enumerate() {
        if rule.starts_with('!') || !is_narrow_reallow(&modify[..index], rule) {
            continue;
        }
        let Some(anchor) = exact_or_subtree_root(rule) else {
            continue;
        };
        if !list.allows(&anchor) {
            continue;
        }
        let kind = if rule.ends_with("/**") {
            AnchorKind::Directory
        } else {
            AnchorKind::File
        };
        grants.push(WriteGrant {
            rule: rule.clone(),
            anchor,
            kind,
        });
    }
    Ok(grants)
}

/// Create every granted path that is absent and lies inside `root`, a
/// directory the caller trusts and may fill.
///
/// Inside `root` no component of a granted path may be a symbolic link,
/// and the path must stay inside `root` once resolved. A missing directory
/// is created owner-only and a missing file empty. A granted path outside
/// `root` is only inspected: an absent one is returned in
/// [`Prepared::unsatisfied`] for the caller to create.
///
/// # Errors
///
/// [`Error::WriteAnchor`] for a granted path that is a link, resolves
/// through one, leaves `root`, or exists as the wrong kind of file;
/// [`Error::Io`] and [`Error::Unresolved`] when the filesystem refuses.
pub fn prepare_write_grants(modify: &[String], root: &Path) -> Result<Prepared> {
    let root = root.canonicalize().map_err(|error| Error::Unresolved {
        what: "write grant preparation root",
        path: root.to_path_buf(),
        source: error,
    })?;
    let mut prepared = Prepared::default();
    for grant in write_grants(modify)? {
        if ensure_anchor(&root, &grant, &mut prepared)? {
            prepared.created.push(grant.anchor);
        }
    }
    Ok(prepared)
}

/// Whether this call created the anchor.
fn ensure_anchor(root: &Path, grant: &WriteGrant, prepared: &mut Prepared) -> Result<bool> {
    let Ok(relative) = grant.anchor.strip_prefix(root) else {
        return inspect_outside(root, grant, prepared);
    };
    // The whole chain inside the root is checked before the anchor itself
    // is looked at: inspecting the anchor follows the links above it, so a
    // target that exists outside the root would pass for the anchor.
    validate_components(root, relative, grant)?;

    match grant.anchor.symlink_metadata() {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(refused(grant, "must not be a symbolic link"));
            }
            let canonical = grant.anchor.canonicalize().map_err(|error| {
                refused(
                    grant,
                    format!("must resolve inside `{}`: {error}", root.display()),
                )
            })?;
            if !canonical.starts_with(root) {
                return Err(refused(
                    grant,
                    format!(
                        "resolves outside the preparation root `{}` as `{}`",
                        root.display(),
                        canonical.display()
                    ),
                ));
            }
            check_kind(grant, &metadata)?;
            return Ok(false);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(Error::io(
                "inspect write grant anchor",
                &grant.anchor,
                error,
            ));
        }
    }

    if let Some(parent) = grant.anchor.parent() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
            .map_err(|error| Error::io("create the parent of write grant anchor", parent, error))?;
        let canonical = parent.canonicalize().map_err(|error| {
            refused(
                grant,
                format!(
                    "has a parent that must resolve inside `{}`: {error}",
                    root.display()
                ),
            )
        })?;
        if !canonical.starts_with(root) {
            return Err(refused(
                grant,
                format!(
                    "has a parent that resolves outside the preparation root `{}` as `{}`",
                    root.display(),
                    canonical.display()
                ),
            ));
        }
    }
    match grant.kind {
        AnchorKind::File => {
            // Created only if nothing is there, link included, with the
            // mode the user's mask gives an ordinary new file.
            open(
                &grant.anchor,
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
                0o666,
            )
            .map_err(|error| Error::io("create write grant anchor", &grant.anchor, error))?;
        }
        AnchorKind::Directory => {
            create_private_dir(&grant.anchor)
                .map_err(|error| Error::io("create write grant anchor", &grant.anchor, error))?;
        }
    }
    Ok(true)
}

fn inspect_outside(root: &Path, grant: &WriteGrant, prepared: &mut Prepared) -> Result<bool> {
    match grant.anchor.symlink_metadata() {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(refused(grant, "must not be a symbolic link"));
            }
            check_kind(grant, &metadata)?;
            Ok(false)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            prepared.unsatisfied.push(Unsatisfied {
                rule: grant.rule.clone(),
                anchor: grant.anchor.clone(),
                reason: format!(
                    "the path does not exist and lies outside the preparation root `{}`, so its \
                     owner must create it first",
                    root.display()
                ),
            });
            Ok(false)
        }
        Err(error) => Err(Error::io(
            "inspect write grant anchor",
            &grant.anchor,
            error,
        )),
    }
}

fn validate_components(root: &Path, relative: &Path, grant: &WriteGrant) -> Result<()> {
    let mut current = root.to_path_buf();
    let count = relative.components().count();
    for (index, component) in relative.components().enumerate() {
        let Component::Normal(component) = component else {
            return Err(refused(
                grant,
                format!(
                    "must name only plain components inside `{}`",
                    root.display()
                ),
            ));
        };
        current.push(component);
        match current.symlink_metadata() {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(refused(
                    grant,
                    format!("resolves through symbolic link `{}`", current.display()),
                ));
            }
            Ok(metadata) if index + 1 < count && !metadata.is_dir() => {
                return Err(refused(
                    grant,
                    format!("resolves through non-directory `{}`", current.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(error) => {
                return Err(Error::io(
                    "inspect a component of write grant anchor",
                    current,
                    error,
                ));
            }
        }
    }
    Ok(())
}

fn check_kind(grant: &WriteGrant, metadata: &std::fs::Metadata) -> Result<()> {
    let matches = match grant.kind {
        AnchorKind::File => metadata.is_file(),
        AnchorKind::Directory => metadata.is_dir(),
    };
    if matches {
        Ok(())
    } else {
        Err(refused(grant, "exists as the wrong kind of file"))
    }
}

fn refused(grant: &WriteGrant, reason: impl Into<String>) -> Error {
    Error::WriteAnchor {
        anchor: grant.anchor.clone(),
        rule: grant.rule.clone(),
        reason: reason.into(),
    }
}
