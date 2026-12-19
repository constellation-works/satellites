//! Where a run's socket lives: what is created, what is refused before
//! anything is created, and what a sweep removes.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "socket fixture: builds the directories a run socket is created in and reads back \
              what was left there"
)]

use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use cw_sandbox::Error;
use cw_sandbox::broker::RunSocket;
use cw_sandbox::process::start_key;

/// A root for a test's broker directory. Short, because the temporary
/// directory a host configures can be too long for a socket address.
fn short_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("cwb")
        .tempdir_in("/tmp")
        .expect("short broker test root")
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("metadata").mode() & 0o7777
}

/// A run directory under `parent` as a server that was killed leaves it,
/// with `owner` as its owner record.
fn leftover(parent: &Path, name: &str, owner: Option<&str>) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir(&dir).expect("leftover run directory");
    fs::write(dir.join("broker.sock"), b"").expect("leftover socket");
    if let Some(owner) = owner {
        fs::write(dir.join("owner"), owner).expect("leftover owner record");
    }
    dir
}

#[test]
fn a_run_directory_is_private_and_names_its_owner() {
    let root = short_root();
    let parent = root.path().join("broker");

    let socket = RunSocket::create(&parent).expect("run socket");

    assert_eq!(mode(&parent), 0o700, "a missing parent is created private");
    assert_eq!(socket.dir().parent(), Some(parent.as_path()));
    assert_eq!(mode(socket.dir()), 0o700);
    assert_eq!(socket.path(), socket.dir().join("broker.sock"));
    assert!(!socket.path().exists(), "the socket is bound by the server");
    let own = start_key(std::process::id()).expect("own start key");
    assert_eq!(
        fs::read_to_string(socket.dir().join("owner")).expect("owner record"),
        format!("{} {}\n", own.pid, own.start)
    );
}

#[test]
fn two_runs_under_one_parent_get_different_directories() {
    let root = short_root();
    let parent = root.path().join("broker");

    let first = RunSocket::create(&parent).expect("first run socket");
    let second = RunSocket::create(&parent).expect("second run socket");

    assert_ne!(first.dir(), second.dir());
    assert!(
        first.dir().is_dir(),
        "a live owner's directory is not swept"
    );
}

#[test]
fn dropping_a_run_socket_removes_its_directory() {
    let root = short_root();
    let parent = root.path().join("broker");
    let socket = RunSocket::create(&parent).expect("run socket");
    let dir = socket.dir().to_path_buf();
    fs::write(socket.path(), b"").expect("stand in for the bound socket");

    drop(socket);

    assert!(!dir.exists());
    assert!(parent.is_dir(), "the parent stays");
}

#[test]
fn a_run_directory_that_holds_something_else_is_left_in_place() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("broker")).expect("run socket");
    let dir = socket.dir().to_path_buf();
    fs::write(dir.join("not-ours"), b"keep").expect("a file the crate did not create");

    drop(socket);

    assert_eq!(
        fs::read(dir.join("not-ours")).expect("the other file"),
        b"keep"
    );
    assert!(!dir.join("owner").exists(), "its own names are removed");
}

#[test]
fn a_relative_parent_is_refused() {
    let error = RunSocket::create(Path::new("broker")).expect_err("a relative parent");

    assert!(matches!(error, Error::Relative { .. }), "{error:?}");
}

#[test]
fn a_socket_path_that_does_not_fit_is_refused_before_anything_is_created() {
    let root = short_root();
    let parent = root.path().join("b".repeat(120));

    let error = RunSocket::create(&parent).expect_err("a path too long for a socket address");

    let Error::SocketPath { length, limit, .. } = error else {
        panic!("unexpected error: {error:?}");
    };
    assert!(length > limit, "{length} > {limit}");
    assert!(limit == 103 || limit == 107, "{limit}");
    assert!(!parent.exists(), "nothing is created for a refused path");
}

#[test]
fn a_symlinked_parent_is_refused() {
    let root = short_root();
    let target = root.path().join("elsewhere");
    fs::create_dir(&target).expect("link target");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o700)).expect("private target");
    let parent = root.path().join("broker");
    symlink(&target, &parent).expect("link the parent");

    let error = RunSocket::create(&parent).expect_err("a parent that is a link");

    assert!(matches!(error, Error::Parent { .. }), "{error:?}");
    assert_eq!(
        fs::read_dir(&target).expect("list the target").count(),
        0,
        "nothing is created through the link"
    );
}

#[test]
fn a_parent_beneath_a_symlink_of_this_user_is_refused() {
    let root = short_root();
    let target = root.path().join("elsewhere");
    fs::create_dir(&target).expect("link target");
    let link = root.path().join("state");
    symlink(&target, &link).expect("link an ancestor");

    let error = RunSocket::create(&link.join("broker")).expect_err("an ancestor that is a link");

    assert!(matches!(error, Error::Parent { .. }), "{error:?}");
    assert_eq!(fs::read_dir(&target).expect("list the target").count(), 0);
}

#[test]
fn a_parent_others_can_enter_is_refused() {
    let root = short_root();
    let parent = root.path().join("broker");
    fs::create_dir(&parent).expect("parent");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).expect("open the parent");

    let error = RunSocket::create(&parent).expect_err("a parent that is not private");

    assert!(matches!(error, Error::Parent { .. }), "{error:?}");
    assert_eq!(fs::read_dir(&parent).expect("list the parent").count(), 0);
}

#[test]
fn a_sweep_removes_only_directories_whose_owner_is_gone() {
    let root = short_root();
    let parent = root.path().join("broker");
    let live = RunSocket::create(&parent).expect("a live run");
    let own = start_key(std::process::id()).expect("own start key");
    // This pid with another start time is a process that has ended.
    let gone = leftover(
        &parent,
        "gone",
        Some(&format!("{} {}\n", own.pid, own.start + 1)),
    );
    let unowned = leftover(&parent, "unowned", None);
    let unreadable = leftover(&parent, "unreadable", Some("not an owner record\n"));
    let linked = parent.join("linked");
    symlink(&gone, &linked).expect("a link to a run directory");

    RunSocket::sweep_orphaned(&parent);

    assert!(!gone.exists(), "a dead owner's directory is removed");
    assert!(live.dir().is_dir(), "a live owner's directory stays");
    assert!(unowned.is_dir(), "a directory with no owner record stays");
    assert!(
        unreadable.is_dir(),
        "an unreadable owner record removes nothing"
    );
    assert!(linked.is_symlink(), "a link is not followed or removed");
}

#[test]
fn creating_a_run_sweeps_the_parent_first() {
    let root = short_root();
    let parent = root.path().join("broker");
    drop(RunSocket::create(&parent).expect("make the parent"));
    let own = start_key(std::process::id()).expect("own start key");
    let gone = leftover(
        &parent,
        "gone",
        Some(&format!("{} {}\n", own.pid, own.start + 1)),
    );

    let _socket = RunSocket::create(&parent).expect("run socket");

    assert!(!gone.exists());
}

#[test]
fn a_sweep_touches_nothing_under_a_parent_that_is_not_private() {
    let root = short_root();
    let parent = root.path().join("broker");
    fs::create_dir(&parent).expect("parent");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).expect("open the parent");
    let own = start_key(std::process::id()).expect("own start key");
    let gone = leftover(
        &parent,
        "gone",
        Some(&format!("{} {}\n", own.pid, own.start + 1)),
    );

    RunSocket::sweep_orphaned(&parent);
    RunSocket::sweep_orphaned(Path::new("relative/broker"));

    assert!(gone.is_dir());
}
