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

use cw_sandbox::Error;
use cw_sandbox::broker::{Kept, RunSocket, Sweep};
use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A root for a test's broker directory. Short, because the temporary
/// directory a host configures can be too long for a socket address.
/// Owner-only (`0700`) whatever the umask.
fn short_root() -> tempfile::TempDir {
    let root = tempfile::Builder::new()
        .prefix("cwb")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .expect("short broker test root");
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700))
        .expect("private broker test root");
    root
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).expect("metadata").mode() & 0o7777
}

/// A run directory under `parent` as a server that was killed leaves it: a
/// socket nobody listens on, and `owner` as its owner record.
fn leftover(parent: &Path, name: &str, owner: Option<&str>) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir(&dir).expect("leftover run directory");
    drop(UnixListener::bind(dir.join("broker.sock")).expect("leftover socket"));
    if let Some(owner) = owner {
        fs::write(dir.join("owner"), owner).expect("leftover owner record");
    }
    dir
}

/// A private broker directory with nothing in it.
fn empty_parent(root: &tempfile::TempDir) -> PathBuf {
    let parent = root.path().join("broker");
    drop(RunSocket::create(&parent).expect("make the parent"));
    parent
}

/// The owner record of this pid with another start time: a process that
/// has ended, whose pid something else now has.
fn ended_owner() -> String {
    let (pid, start) = own_owner();
    format!("{pid} {}\n", start + 1)
}

/// This process's pid and start time, as a run directory of its own records
/// them.
fn own_owner() -> (u32, u64) {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("own")).expect("a run socket");
    let record = fs::read_to_string(socket.dir().join("owner")).expect("owner record");
    let (pid, start) = record
        .trim_end()
        .split_once(' ')
        .expect("a pid and a start");
    (
        pid.parse().expect("a pid"),
        start.parse().expect("a start time"),
    )
}

/// The pid of a process that has exited and been reaped, so the kernel has
/// no process with it.
fn reaped_pid() -> u32 {
    let mut child = Command::new("/usr/bin/true")
        .spawn()
        .expect("start a process that exits at once");
    let pid = child.id();
    child.wait().expect("reap it");
    pid
}

/// Whether `dir` still holds the socket and the owner record `owner`.
fn untouched(dir: &Path, owner: &str) -> bool {
    dir.join("broker.sock").exists()
        && fs::read_to_string(dir.join("owner")).is_ok_and(|record| record == owner)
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
    let (pid, start) = own_owner();
    assert_eq!(pid, std::process::id());
    assert_eq!(
        fs::read_to_string(socket.dir().join("owner")).expect("owner record"),
        format!("{pid} {start}\n")
    );
}

/// Linux passes a parent's set-group-id bit to a new directory.
#[test]
fn a_run_directory_takes_no_extra_mode_bits_from_its_parent() {
    let root = short_root();
    let parent = empty_parent(&root);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o2700)).expect("set-group-id");

    let socket = RunSocket::create(&parent).expect("run socket");

    assert_eq!(mode(socket.dir()), 0o700);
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

    drop(socket);

    assert!(!dir.exists());
    assert!(parent.is_dir(), "the parent stays");
}

#[test]
fn removing_a_run_socket_reports_a_directory_it_had_to_leave() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("broker")).expect("run socket");
    let dir = socket.dir().to_path_buf();
    fs::write(dir.join("not-ours"), b"keep").expect("a file the crate did not create");

    let error = socket.remove().expect_err("a directory that is not empty");

    assert!(
        matches!(&error, Error::Io { path, .. } if *path == dir),
        "{error:?}"
    );
    assert_eq!(
        fs::read(dir.join("not-ours")).expect("the other file"),
        b"keep"
    );
    assert!(!dir.join("owner").exists(), "its own names are removed");
}

/// The value never bound that name, so what holds it is not its to remove.
#[test]
fn a_run_socket_leaves_a_socket_name_it_did_not_bind() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("broker")).expect("run socket");
    let taken = socket.path().to_path_buf();
    fs::write(&taken, b"keep").expect("a file where the socket would go");

    drop(socket);

    assert_eq!(fs::read(&taken).expect("the file"), b"keep");
}

/// An owner record that was replaced is not one this value wrote.
#[test]
fn a_run_socket_leaves_an_owner_record_that_became_a_link() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("broker")).expect("run socket");
    let dir = socket.dir().to_path_buf();
    let target = root.path().join("elsewhere");
    fs::write(&target, b"keep").expect("the link's target");
    fs::remove_file(dir.join("owner")).expect("remove the owner record");
    symlink(&target, dir.join("owner")).expect("put a link in its place");

    let error = socket.remove().expect_err("a name that is not the crate's");

    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    assert!(dir.join("owner").is_symlink(), "the link stays");
    assert_eq!(fs::read(&target).expect("the target"), b"keep");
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
fn a_sweep_removes_a_directory_whose_owner_pid_is_gone() {
    let root = short_root();
    let parent = empty_parent(&root);
    let gone = leftover(&parent, "gone", Some(&format!("{} 7\n", reaped_pid())));

    let swept = RunSocket::sweep_orphaned(&parent);

    assert!(!gone.exists(), "{swept:?}");
    assert_eq!(
        swept,
        Sweep {
            removed: vec![gone],
            kept: Vec::new()
        }
    );
}

#[test]
fn a_sweep_removes_a_directory_whose_owner_pid_is_another_process_now() {
    let root = short_root();
    let parent = empty_parent(&root);
    let gone = leftover(&parent, "gone", Some(&ended_owner()));

    let swept = RunSocket::sweep_orphaned(&parent);

    assert!(!gone.exists(), "{swept:?}");
    assert_eq!(swept.removed, [gone]);
    assert_eq!(swept.kept, []);
}

#[test]
fn a_sweep_leaves_a_directory_whose_owner_runs_and_does_not_list_it() {
    let root = short_root();
    let parent = root.path().join("broker");
    let live = RunSocket::create(&parent).expect("a live run");
    let (pid, start) = own_owner();
    let record = format!("{pid} {start}\n");
    let other = leftover(&parent, "other", Some(&record));

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(swept, Sweep::default());
    assert!(live.dir().join("owner").is_file());
    assert!(untouched(&other, &record));
}

/// A pid no process can have says nothing about whether the owner runs.
#[test]
fn a_sweep_leaves_and_reports_a_directory_whose_owner_cannot_be_looked_up() {
    let root = short_root();
    let parent = empty_parent(&root);
    let zero = leftover(&parent, "a", Some("0 7\n"));
    let huge = leftover(&parent, "b", Some("4294967295 7\n"));

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(swept.removed, Vec::<PathBuf>::new());
    assert_eq!(
        swept.kept,
        [
            (zero.clone(), Kept::OwnerUnknown { pid: 0 }),
            (huge.clone(), Kept::OwnerUnknown { pid: u32::MAX })
        ]
    );
    assert!(untouched(&zero, "0 7\n") && untouched(&huge, "4294967295 7\n"));
}

#[test]
fn a_sweep_leaves_and_reports_a_directory_with_no_owner_record() {
    let root = short_root();
    let parent = empty_parent(&root);
    let unowned = leftover(&parent, "unowned", None);

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(swept.removed, Vec::<PathBuf>::new());
    assert_eq!(swept.kept, [(unowned.clone(), Kept::NoOwnerRecord)]);
    assert!(unowned.join("broker.sock").exists());
}

/// Each record names an owner that has ended, and is not exactly what the
/// crate writes: none of them is acted on.
#[test]
fn a_sweep_leaves_and_reports_a_directory_whose_owner_record_is_not_exact() {
    let root = short_root();
    let parent = empty_parent(&root);
    let ended = ended_owner();
    let exact = ended.trim_end();
    let records = [
        String::new(),
        "not an owner record\n".to_owned(),
        exact.to_owned(),
        format!("{exact} extra\n"),
        format!("{exact}\nextra\n"),
        format!("{exact}\n\n"),
        format!(" {exact}\n"),
        format!("+{exact}\n"),
        format!("0{exact}\n"),
        exact.replace(' ', "  ") + "\n",
        exact.replace(' ', "\t") + "\n",
    ];
    let dirs: Vec<PathBuf> = records
        .iter()
        .enumerate()
        .map(|(index, record)| leftover(&parent, &format!("r{index:02}"), Some(record)))
        .collect();

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(swept.removed, Vec::<PathBuf>::new());
    let expected: Vec<(PathBuf, Kept)> = dirs
        .iter()
        .map(|dir| (dir.clone(), Kept::BadOwnerRecord))
        .collect();
    assert_eq!(swept.kept, expected);
    for (dir, record) in dirs.iter().zip(&records) {
        assert!(untouched(dir, record), "{record:?}");
    }
}

/// A new run directory sweeps its siblings, and acts on no owner record it
/// cannot have written: one too large, or one that is not a regular file.
#[test]
fn creating_a_run_socket_leaves_a_directory_whose_owner_record_is_not_a_small_file() {
    let root = short_root();
    let parent = empty_parent(&root);
    let large = leftover(&parent, "a-large", Some(&ended_owner().repeat(64)));
    let folder = leftover(&parent, "b-folder", None);
    fs::create_dir(folder.join("owner")).expect("a directory named owner");
    let pipe = leftover(&parent, "c-pipe", None);
    let made = Command::new("mkfifo")
        .arg(pipe.join("owner"))
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "{made:?}");

    let socket = RunSocket::create(&parent).expect("create beside them");

    assert_eq!(socket.swept().removed, Vec::<PathBuf>::new());
    assert_eq!(
        socket.swept().kept,
        [large, folder, pipe].map(|dir| (dir, Kept::BadOwnerRecord))
    );
}

/// A link is read as what it is, not as the record it points at.
#[test]
fn a_sweep_does_not_read_an_owner_record_through_a_link() {
    let root = short_root();
    let parent = empty_parent(&root);
    let record = root.path().join("record");
    fs::write(&record, ended_owner()).expect("a record elsewhere");
    let linked = leftover(&parent, "linked", None);
    symlink(&record, linked.join("owner")).expect("link the owner record");
    let folder = leftover(&parent, "folder", None);
    fs::create_dir(folder.join("owner")).expect("a directory named owner");

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(
        swept.kept,
        [
            (folder.clone(), Kept::BadOwnerRecord),
            (linked.clone(), Kept::BadOwnerRecord)
        ]
    );
    assert!(linked.join("owner").is_symlink() && linked.join("broker.sock").exists());
    assert!(folder.join("owner").is_dir() && record.is_file());
}

/// The owner has ended, and the directory holds something the crate does
/// not create: nothing in it is removed, the owner record included.
#[test]
fn a_sweep_leaves_whole_a_directory_that_holds_something_not_the_crates() {
    let root = short_root();
    let parent = empty_parent(&root);
    let ended = ended_owner();
    let extra = leftover(&parent, "extra", Some(&ended));
    fs::write(extra.join("not-ours"), b"keep").expect("another file");
    let plain = parent.join("plain");
    fs::create_dir(&plain).expect("a run directory");
    fs::write(plain.join("owner"), &ended).expect("its owner record");
    fs::write(plain.join("broker.sock"), b"keep").expect("a file named as the socket");

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(swept.removed, Vec::<PathBuf>::new());
    assert_eq!(
        swept.kept,
        [
            (extra.clone(), Kept::NotOurs),
            (plain.clone(), Kept::NotOurs)
        ]
    );
    assert!(untouched(&extra, &ended) && extra.join("not-ours").is_file());
    assert_eq!(
        fs::read(plain.join("broker.sock")).expect("the file"),
        b"keep"
    );
    assert!(untouched(&plain, &ended));
}

#[test]
fn a_sweep_does_not_follow_or_remove_a_link_to_a_run_directory() {
    let root = short_root();
    let parent = empty_parent(&root);
    let ended = ended_owner();
    let elsewhere = root.path().join("elsewhere");
    fs::create_dir(&elsewhere).expect("a directory outside the parent");
    let target = leftover(&elsewhere, "gone", Some(&ended));
    let linked = parent.join("linked");
    symlink(&target, &linked).expect("a link to a run directory");
    fs::write(parent.join("a-file"), b"keep").expect("a file beside the run directories");

    let swept = RunSocket::sweep_orphaned(&parent);

    assert_eq!(swept, Sweep::default());
    assert!(linked.is_symlink() && untouched(&target, &ended));
    assert!(parent.join("a-file").is_file());
}

#[test]
fn creating_a_run_sweeps_the_parent_first_and_keeps_the_report() {
    let root = short_root();
    let parent = empty_parent(&root);
    let gone = leftover(&parent, "gone", Some(&ended_owner()));
    let unowned = leftover(&parent, "unowned", None);

    let socket = RunSocket::create(&parent).expect("run socket");

    assert!(!gone.exists());
    assert_eq!(socket.swept().removed, [gone]);
    assert_eq!(socket.swept().kept, [(unowned, Kept::NoOwnerRecord)]);
}

#[test]
fn a_sweep_touches_nothing_under_a_parent_that_is_not_private() {
    let root = short_root();
    let parent = root.path().join("broker");
    fs::create_dir(&parent).expect("parent");
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).expect("open the parent");
    let ended = ended_owner();
    let gone = leftover(&parent, "gone", Some(&ended));

    let open = RunSocket::sweep_orphaned(&parent);
    let relative = RunSocket::sweep_orphaned(Path::new("relative/broker"));

    assert_eq!((open, relative), (Sweep::default(), Sweep::default()));
    assert!(untouched(&gone, &ended));
}
