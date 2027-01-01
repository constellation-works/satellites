//! Physical paths and write root creation, through the public API.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "path fixture: builds the directories, files and links a path is resolved through"
)]

use cw_sandbox::Error;
use cw_sandbox::path::{create_write_root, physical};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

fn root() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().canonicalize().expect("canonical root");
    (temp, path)
}

fn mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .expect("metadata")
        .permissions()
        .mode()
        & 0o7777
}

#[test]
fn an_existing_path_is_its_canonical_path() {
    let (_temp, root) = root();
    std::fs::create_dir(root.join("real")).expect("real");
    symlink(root.join("real"), root.join("alias")).expect("symlink");

    assert_eq!(physical(&root.join("alias")), root.join("real"));
}

/// The case a name-only fallback gets wrong: an existing link ancestor with
/// an absent child. The child cannot be canonicalized, and the path must
/// still land under the directory the link points at.
#[test]
fn a_missing_tail_lands_under_the_physical_ancestor() {
    let (_temp, root) = root();
    std::fs::create_dir(root.join("real")).expect("real");
    symlink(root.join("real"), root.join("alias")).expect("symlink");

    assert_eq!(
        physical(&root.join("alias/new/file.txt")),
        root.join("real/new/file.txt")
    );
}

#[test]
fn a_parent_step_after_a_missing_name_cancels_it() {
    let (_temp, root) = root();
    std::fs::create_dir(root.join("workspace")).expect("workspace");

    assert_eq!(
        physical(&root.join("workspace/missing_dir/../file")),
        root.join("workspace/file")
    );
}

/// `..` below a missing directory must still climb out: dropping it would
/// let a traversal through a name that does not exist look contained.
#[test]
fn parent_steps_past_the_missing_tail_climb_the_resolved_prefix() {
    let (_temp, root) = root();
    std::fs::create_dir(root.join("workspace")).expect("workspace");

    assert_eq!(
        physical(&root.join("workspace/missing_dir/../../outside/secret")),
        root.join("outside/secret")
    );
}

/// The kernel follows a link before it applies `..`, so `link/..` is the
/// parent of the link's target, not the directory the link sits in.
#[test]
fn a_parent_step_after_a_link_climbs_from_the_links_target() {
    let (_temp, root) = root();
    std::fs::create_dir_all(root.join("outside/inner")).expect("outside");
    std::fs::create_dir(root.join("workspace")).expect("workspace");
    symlink(root.join("outside/inner"), root.join("workspace/link")).expect("symlink");

    assert_eq!(
        physical(&root.join("workspace/link/../secret")),
        root.join("outside/secret")
    );
}

#[test]
fn a_relative_path_is_collapsed_by_name_and_never_joined_to_a_working_directory() {
    assert_eq!(physical(Path::new("a/./b/../c")), PathBuf::from("a/c"));
    assert_eq!(physical(Path::new("../a")), PathBuf::from("a"));
}

#[test]
fn an_existing_write_root_is_returned_canonical_and_left_as_it_is() {
    let (_temp, root) = root();
    let real = root.join("real");
    std::fs::create_dir(&real).expect("real");
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    symlink(&real, root.join("alias")).expect("symlink");

    assert_eq!(
        create_write_root(&root.join("alias")).expect("existing root"),
        real
    );
    assert_eq!(mode(&real), 0o755, "an existing directory is not modified");
}

#[test]
fn a_missing_write_root_is_created_owner_only_one_component_at_a_time() {
    let (_temp, root) = root();
    let wanted = root.join("state/plugin/data");

    let created = create_write_root(&wanted).expect("create the chain");

    assert_eq!(created, wanted);
    for made in [
        root.join("state"),
        root.join("state/plugin"),
        root.join("state/plugin/data"),
    ] {
        assert_eq!(mode(&made), 0o700, "{}", made.display());
    }
}

/// The created directory is the one [`physical`] named before anything
/// existed, so a caller's check and the grant describe one place.
#[test]
fn a_write_root_under_a_linked_ancestor_is_created_where_it_resolved() {
    let (_temp, root) = root();
    std::fs::create_dir(root.join("real")).expect("real");
    symlink(root.join("real"), root.join("alias")).expect("symlink");
    let wanted = root.join("alias/new/root");
    let expected = physical(&wanted);

    let created = create_write_root(&wanted).expect("create under the link's target");

    assert_eq!(created, expected);
    assert_eq!(created, root.join("real/new/root"));
    assert!(created.is_dir());
}

#[test]
fn a_dangling_link_standing_as_the_write_root_is_refused_and_not_followed() {
    let (_temp, root) = root();
    let wanted = root.join("dangling");
    symlink(root.join("nowhere"), &wanted).expect("symlink");

    let error = create_write_root(&wanted).expect_err("a link must not be followed");

    assert!(
        matches!(&error, Error::Link { link, .. } if *link == wanted),
        "got {error:?}"
    );
    assert!(error.to_string().contains("symbolic link"), "{error}");
    assert!(
        !root.join("nowhere").exists(),
        "nothing may be created through the link"
    );
}

#[test]
fn a_write_root_whose_ancestor_is_a_file_is_refused() {
    let (_temp, root) = root();
    std::fs::write(root.join("file"), b"x").expect("file");

    let error =
        create_write_root(&root.join("file/child")).expect_err("a file cannot hold a directory");

    // Resolution stops at the file, which exists, so the first missing
    // component cannot be created beneath it.
    assert!(
        matches!(error, Error::Io { .. } | Error::NotDirectory { .. }),
        "got {error:?}"
    );
    assert!(!root.join("file/child").exists());
}

/// A relative root would be created against the working directory, which
/// the crate does not read.
#[test]
fn a_relative_write_root_is_refused() {
    let relative = Path::new("cw-sandbox-relative-root");

    let error = create_write_root(relative).expect_err("a relative root must be refused");

    assert!(
        matches!(&error, Error::Relative { what: "write root", path } if path == relative),
        "got {error:?}"
    );
    assert!(!relative.exists(), "nothing is created");
}

#[test]
fn a_parent_component_below_a_file_cannot_keep_its_place() {
    use cw_sandbox::bwrap::Rules;
    use cw_sandbox::rule::WriteScope;
    let (_temp, root) = root();
    std::fs::write(root.join("file"), b"x").expect("file");
    for tail in ["file/..", "file/../target"] {
        let rules = [root.join(tail).display().to_string()];
        let scope = WriteScope {
            root: &root,
            rules: &rules,
        };
        assert!(
            matches!(Rules::expand(&rules, Some(scope)), Err(Error::Scope { .. })),
            "{tail}"
        );
    }
}
