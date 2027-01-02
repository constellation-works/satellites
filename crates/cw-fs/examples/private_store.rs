//! A private data directory: create and check its root, take its lock, write a
//! record durably, append to a log, and read both back within a cap.
//!
//! Run with `cargo run -p cw-fs --example private_store` under a umask that
//! preserves owner write and search permissions on its temporary directory,
//! and all owner permissions on the nested `store` (for example, `0022`). It
//! removes the temporary directory on exit.

use cw_fs::dir::private_root;
use cw_fs::{Cap, Lock, append, list, read, write_atomic};
use std::io::Write as _;
use std::time::Duration;

/// A temporary directory requested at `0700`; the umask can remove owner
/// permissions. `private_root` needs owner write and search on this directory
/// to create the nested `store`; subsequent file operations need all owner
/// permissions on `store`.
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
