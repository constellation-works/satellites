#![expect(
    clippy::disallowed_methods,
    reason = "sweep fixture: builds run directories as a killed server leaves them and reads \
              back what a sweep left"
)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

use crate::broker::RunSocket;
use crate::broker::socket::{Kept, sweep};
use crate::process::{Presence, StartKey, start_key};

const OWNER: StartKey = StartKey {
    pid: 4242,
    start: 7,
};

/// A run directory under `parent` whose record names [`OWNER`].
fn leftover(parent: &Path, name: &str) -> PathBuf {
    let dir = parent.join(name);
    fs::create_dir(&dir).expect("leftover run directory");
    drop(UnixListener::bind(dir.join("broker.sock")).expect("leftover socket"));
    fs::write(dir.join("owner"), "4242 7\n").expect("leftover owner record");
    dir
}

fn parent() -> tempfile::TempDir {
    let root = tempfile::Builder::new()
        .prefix("cwb")
        .tempdir_in("/tmp")
        .expect("short broker test root");
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).expect("private root");
    root
}

fn untouched(dir: &Path) -> bool {
    dir.join("broker.sock").exists()
        && fs::read_to_string(dir.join("owner")).is_ok_and(|record| record == "4242 7\n")
}

/// The case no real process can be made to show on demand: the owner runs,
/// and the kernel will not describe it.
#[test]
fn an_owner_that_cannot_be_described_keeps_its_directory_whole() {
    let root = parent();
    let dir = leftover(root.path(), "run");

    let swept = sweep(root.path(), &|pid| {
        assert_eq!(pid, OWNER.pid);
        Presence::Unknown
    });

    assert_eq!(swept.removed, Vec::<PathBuf>::new());
    assert_eq!(
        swept.kept,
        [(dir.clone(), Kept::OwnerUnknown { pid: 4242 })]
    );
    assert!(untouched(&dir));
}

#[test]
fn each_answer_about_the_owner_decides_one_directory() {
    let root = parent();
    let dir = leftover(root.path(), "run");

    let running = sweep(root.path(), &|_pid| Presence::Running(OWNER));
    assert!(running.removed.is_empty() && running.kept.is_empty());
    assert!(untouched(&dir), "an owner that runs keeps its directory");

    let other = StartKey {
        pid: OWNER.pid,
        start: OWNER.start + 1,
    };
    let reused = sweep(root.path(), &|_pid| Presence::Running(other));
    assert_eq!(
        reused.removed,
        std::slice::from_ref(&dir),
        "the pid is another process"
    );

    let dir = leftover(root.path(), "run");
    let gone = sweep(root.path(), &|_pid| Presence::Gone);
    assert_eq!(gone.removed, std::slice::from_ref(&dir));
    assert!(!dir.exists());
}

/// Nobody is asked about the owner of a record that is not exact.
#[test]
fn a_record_with_a_field_after_the_start_time_is_never_looked_up() {
    let root = parent();
    let dir = leftover(root.path(), "run");
    fs::write(dir.join("owner"), "4242 7 8\n").expect("a longer record");

    let swept = sweep(root.path(), &|pid| {
        panic!("the owner of a bad record was looked up: {pid}")
    });

    assert_eq!(swept.kept, [(dir.clone(), Kept::BadOwnerRecord)]);
    assert!(dir.join("broker.sock").exists() && dir.join("owner").exists());
}

#[test]
fn a_run_directory_records_this_process_under_its_start_key() {
    let root = parent();
    let socket = RunSocket::create(&root.path().join("broker")).expect("a run socket");
    let own = start_key(std::process::id()).expect("own start key");

    assert_eq!(
        fs::read_to_string(socket.dir().join("owner")).expect("owner record"),
        format!("{} {}\n", own.pid, own.start)
    );
}
