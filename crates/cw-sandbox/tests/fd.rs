//! Inherited descriptors, through the public API.
//!
//! `fd::attach` overwrites every target number in the forked child. Anything
//! the parent opened for its own use in that child is read after that remap,
//! so it has to live above every target. These pin the numbers and not the
//! spawn, so no ordering of the rest of the suite decides whether the
//! invariant holds.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "fd fixture: opens files to have descriptors to pass, and runs one short child"
)]
#![expect(
    unsafe_code,
    reason = "fd fixture: reads a descriptor's flags with fcntl to check close-on-exec"
)]

use cw_sandbox::fd::{self, Inherited};
use std::io::{Read as _, Write as _};
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::process::Command;
use std::sync::Arc;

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

    let after = fd::clear_of(fd, &targets).expect("relocate off the target");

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

    assert_eq!(
        fd::clear_of(fd, &targets).expect("no move").as_raw_fd(),
        number
    );
}

#[test]
fn with_nothing_inherited_no_descriptor_moves() {
    let (_dir, fd) = credential("x");
    let number = fd.as_raw_fd();
    assert_eq!(fd::clear_of(fd, &[]).expect("no move").as_raw_fd(), number);
}

/// The child sees the parent's open file at the target number, though the
/// source was close-on-exec in the parent.
#[test]
fn a_child_reads_an_inherited_descriptor_at_its_target_number() {
    let (_dir, source) = credential("CREDENTIAL_SENTINEL");
    assert!(cloexec(&source), "std opens files close-on-exec");
    let target = source.as_raw_fd() + 20;
    // `bash`, because `dash` accepts only a one-digit descriptor in a redirection.
    let mut command = Command::new("/bin/bash");
    command
        .args(["-c", &format!("cat <&{target}")])
        .env_clear()
        .stdin(std::process::Stdio::null());

    fd::attach(
        &mut command,
        &[Inherited {
            source: Arc::new(source),
            target,
        }],
    );
    let output = command.output().expect("run the child");

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "CREDENTIAL_SENTINEL"
    );
}

/// The command holds the object, so what the caller drops, and what it
/// opens afterwards, changes nothing for the child.
#[test]
fn a_child_gets_the_object_it_was_given_after_the_caller_drops_its_handle() {
    let (_dir, source) = credential("GIVEN");
    let (_other_dir, other) = credential("OPENED_LATER");
    let source = Arc::new(source);
    let target = source.as_raw_fd() + 20;
    let mut command = Command::new("/bin/bash");
    command
        .args(["-c", &format!("cat <&{target}")])
        .env_clear()
        .stdin(std::process::Stdio::null());
    let inherited = [Inherited {
        source: source.clone(),
        target,
    }];

    fd::attach(&mut command, &inherited);
    drop((source, inherited));
    let _later = other.try_clone().expect("another descriptor");
    let output = command.output().expect("run the child");

    assert_eq!(String::from_utf8_lossy(&output.stdout), "GIVEN");
}

/// The parent's end of a pipe it handed over closes with the command, and
/// the reader then sees the end.
#[test]
fn a_pipe_ends_once_the_child_has_exited_and_the_command_is_dropped() {
    let (mut reader, writer) = std::io::pipe().expect("a pipe");
    let target = writer.as_raw_fd() + 20;
    let mut command = Command::new("/bin/bash");
    command
        .args(["-c", &format!("echo written >&{target}")])
        .env_clear()
        .stdin(std::process::Stdio::null());
    fd::attach(
        &mut command,
        &[Inherited {
            source: Arc::new(writer),
            target,
        }],
    );

    let status = command.status().expect("run the child");
    drop(command);
    let mut read = String::new();
    reader.read_to_string(&mut read).expect("read to the end");

    assert!(status.success(), "{status}");
    assert_eq!(read, "written\n");
}

/// Each target gets what its source named before any mapping ran, so a
/// number can be both a target and a source.
#[test]
fn an_earlier_target_does_not_overwrite_a_later_source() {
    let (_first_dir, first) = credential("first,");
    let (_second_dir, second) = credential("second,");
    let (one, two) = (first.as_raw_fd(), second.as_raw_fd());
    let mut command = Command::new("/bin/bash");
    command
        .args(["-c", &format!("cat <&{one}; cat <&{two}")])
        .env_clear()
        .stdin(std::process::Stdio::null());

    // A swap: each target is the other mapping's source.
    fd::attach(
        &mut command,
        &[
            Inherited {
                source: Arc::new(first),
                target: two,
            },
            Inherited {
                source: Arc::new(second),
                target: one,
            },
        ],
    );
    let output = command.output().expect("run the child");

    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&output.stdout), "second,first,");
}
