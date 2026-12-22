//! Moving a descriptor clear of the numbers a child remaps.

#![expect(
    clippy::disallowed_types,
    reason = "fd fixture: opens files to have descriptors to move"
)]
#![expect(
    unsafe_code,
    reason = "fd fixture: reads a descriptor's flags with fcntl to check close-on-exec"
)]

use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::sync::Arc;

use crate::fd::{Inherited, clear_of};

/// An `OwnedFd` on a file holding `contents`, so a relocation can be checked
/// to have carried the open file with it and not opened a new one.
fn credential(contents: &str) -> (tempfile::TempDir, OwnedFd) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("record");
    let mut file = std::fs::File::create(&path).expect("create");
    file.write_all(contents.as_bytes()).expect("write");
    drop(file);
    let fd = OwnedFd::from(std::fs::File::open(&path).expect("open"));
    (dir, fd)
}

/// A mapping onto `target`, for a test that looks at the numbers alone.
fn onto(target: i32) -> Inherited {
    Inherited {
        source: Arc::new(std::fs::File::open("/dev/null").expect("open")),
        target,
    }
}

fn cloexec(fd: &OwnedFd) -> bool {
    // SAFETY: `fd` is an open descriptor owned by the caller and `F_GETFD`
    // only reads its flags.
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
    assert!(flags >= 0, "F_GETFD: {}", std::io::Error::last_os_error());
    flags & libc::FD_CLOEXEC != 0
}

/// A descriptor that lands on a number the child remaps is replaced by the
/// inherited one. The relocation has to clear every target, not just the one
/// the descriptor happened to be sitting on.
#[test]
fn a_descriptor_on_a_remapped_number_is_lifted_above_every_target() {
    let (_dir, fd) = credential("credential-bytes\n");
    let collision = fd.as_raw_fd();
    let highest = collision + 5;
    let targets = [onto(collision), onto(highest)];

    let after = clear_of(fd, &targets).expect("relocate off the target");

    assert!(
        after.as_raw_fd() > highest,
        "moved to {} which the child still overwrites (targets {collision} and {highest})",
        after.as_raw_fd()
    );
    assert!(
        cloexec(&after),
        "a relocated descriptor that lost close-on-exec leaks into every child"
    );

    // Same open file, not a re-open: the relocation must not depend on the
    // descriptor still being nameable by path.
    let mut moved = std::fs::File::from(after);
    let mut read = String::new();
    moved.read_to_string(&mut read).expect("read the moved fd");
    assert_eq!(read, "credential-bytes\n");
}

#[test]
fn a_descriptor_already_above_every_target_stays_where_it_is() {
    let (_dir, fd) = credential("x");
    let number = fd.as_raw_fd();
    let targets = [onto(number - 1)];

    assert_eq!(clear_of(fd, &targets).expect("no move").as_raw_fd(), number);
}

#[test]
fn with_nothing_inherited_no_descriptor_moves() {
    let (_dir, fd) = credential("x");
    let number = fd.as_raw_fd();
    assert_eq!(clear_of(fd, &[]).expect("no move").as_raw_fd(), number);
}
