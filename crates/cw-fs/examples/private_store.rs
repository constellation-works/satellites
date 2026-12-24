//! A private data directory: create and check its root, take its lock, write a
//! record durably, append to a log, and read both back within a cap.
//!
//! Run with `cargo run -p cw-fs --example private_store`. It works in a
//! temporary directory and removes it on exit.

use cw_fs::dir::private_root;
use cw_fs::{Cap, Lock, append, list, read, write_atomic};
use std::io::Write as _;
use std::time::Duration;

/// A temporary directory only this user can use, whatever the umask: the kit
/// refuses a data directory that others can write to, or one below such a
/// directory.
fn scratch_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder.tempdir()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scratch = scratch_dir()?;
    // Creates the root owner-only, and checks it and the directories above
    // it before any path under it is used.
    let root = private_root(&scratch.path().join("store"), true)?.ok_or("no private root")?;

    // Every writer holds the lock for its whole read-modify-write.
    let lock = Lock::acquire(
        &root.join(".lock"),
        "example writer",
        Duration::from_secs(5),
    )?;
    write_atomic(&root.join("config.json"), br#"{"theme":"dark"}"#)?;
    append(&root.join("audit.jsonl"), b"{\"event\":\"configured\"}\n")?;
    drop(lock);

    let mut out = std::io::stdout().lock();
    for name in list(&root)? {
        let bytes = read(&root.join(&name), Cap::bytes(64 * 1024))?;
        writeln!(out, "{name}: {} bytes", bytes.len())?;
    }
    Ok(())
}
