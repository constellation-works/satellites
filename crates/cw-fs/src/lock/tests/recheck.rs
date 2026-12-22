//! The checks on an open lock file.

#![expect(
    clippy::disallowed_methods,
    reason = "lock fixture: widens the mode of a lock file after it was opened"
)]

use std::os::unix::fs::PermissionsExt as _;

use crate::Error;
use crate::file::{Access, open_regular};
use crate::lock::check_lock_file;

#[test]
fn a_mode_widened_after_the_open_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".lock");
    let file = open_regular(&path, Access::Lock, "open lock file")?;
    check_lock_file(&file, &path)?;

    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640))?;

    let checked = check_lock_file(&file, &path);
    assert!(
        matches!(checked, Err(Error::Permissions { .. })),
        "{checked:?}"
    );
    Ok(())
}
