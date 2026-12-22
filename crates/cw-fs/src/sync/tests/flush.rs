#![expect(
    clippy::disallowed_methods,
    reason = "flush fixture: makes a file, a link and a FIFO to stand where a directory should"
)]

use std::io;
use std::os::unix::fs::symlink;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use crate::error::Error;
use crate::sync::sync_parent;

fn not_a_directory(result: crate::error::Result<()>) -> bool {
    matches!(result, Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::NotADirectory)
}

#[test]
fn a_parent_that_is_a_file_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("file");
    std::fs::write(&file, b"x").expect("a file");

    assert!(not_a_directory(sync_parent(&file.join("entry"))));
}

#[test]
fn a_parent_that_is_a_fifo_is_refused_without_waiting_for_a_writer() {
    let dir = tempfile::tempdir().expect("tempdir");
    let fifo = dir.path().join("fifo");
    let made = Command::new("mkfifo").arg(&fifo).status().expect("mkfifo");
    assert!(made.success(), "{made:?}");
    let (send, done) = mpsc::channel();
    thread::spawn(move || send.send(not_a_directory(sync_parent(&fifo.join("entry")))));

    let refused = done.recv_timeout(Duration::from_secs(10));

    assert_eq!(refused, Ok(true), "the flush waited on the FIFO or passed");
}

#[test]
fn a_parent_reached_through_a_link_is_flushed() {
    let dir = tempfile::tempdir().expect("tempdir");
    let link = dir.path().join("link");
    symlink(dir.path(), &link).expect("a link");

    assert!(sync_parent(&link.join("entry")).is_ok());
}
