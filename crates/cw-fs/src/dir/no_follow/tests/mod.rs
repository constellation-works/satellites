//! Replace the directory at specific points that the public API cannot pause at.

#![expect(
    clippy::disallowed_methods,
    reason = "directory fixtures rename a directory and inspect the replacement's mode"
)]

use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};

use super::{Entry, Error, Mode, OPEN};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn fixture<'case>(
    parent: &'case std::os::fd::OwnedFd,
    path: &'case std::path::Path,
) -> Entry<'case> {
    Entry {
        parent,
        name: OsStr::new("child"),
        path,
    }
}

#[test]
fn a_replacement_link_never_receives_the_new_directory_mode() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
    let path = root.path().join("child");
    let entry = fixture(&parent, &path);
    let target = root.path().join("target");
    fs::create_dir(&target)?;
    fs::set_permissions(&target, Permissions::from_mode(0o750))?;
    fs::create_dir(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o500))?;
    let bound = entry.open()?;
    let original = root.path().join("original");
    fs::rename(&path, &original)?;
    symlink(&target, &path)?;
    assert!(matches!(entry.finish(&bound), Err(Error::Symlink { .. })));
    assert_eq!(fs::metadata(&original)?.mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&target)?.mode() & 0o777, 0o750);
    assert!(matches!(entry.created(), Err(Error::Symlink { .. })));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn an_unopenable_replacement_keeps_its_mode_on_creation_and_retry() -> TestResult {
    // Root can open either mode, so there is no denied open to exercise.
    if rustix::process::geteuid().is_root() {
        let reason = concat!(
            "an_unopenable_replacement_keeps_its_mode_on_creation_and_retry requires ",
            "a non-root user to exercise permission-denied opens"
        );
        if std::env::var_os("CI").is_some() {
            return Err(reason.into());
        }
        use std::io::Write as _;
        writeln!(std::io::stderr().lock(), "skipped: {reason}")?;
        return Ok(());
    }
    for mode in [0o200, 0] {
        let root = tempfile::tempdir()?;
        let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
        let path = root.path().join("child");
        let entry = fixture(&parent, &path);
        fs::create_dir(&path)?;
        // Replace the entry between mkdirat and the first open.
        fs::rename(&path, root.path().join("original"))?;
        fs::create_dir(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(mode))?;
        let created = entry.created();
        let after_creation = fs::metadata(&path)?.mode() & 0o777;
        let retry = entry.ensure();
        let after_retry = fs::metadata(&path)?.mode() & 0o777;
        fs::set_permissions(&path, Permissions::from_mode(0o700))?;
        assert_eq!(after_creation, mode);
        assert_eq!(after_retry, mode);
        for result in [created, retry] {
            assert!(matches!(
                result,
                Err(Error::Io { path: failed, source, .. })
                    if failed == path && source.kind() == std::io::ErrorKind::PermissionDenied
            ));
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn repair_stays_with_the_open_directory_when_its_name_is_replaced() -> TestResult {
    for mode in [0o200, 0] {
        let root = tempfile::tempdir()?;
        let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
        let path = root.path().join("child");
        let entry = fixture(&parent, &path);
        fs::create_dir(&path)?;
        let bound = entry.open()?;
        // Keep a descriptor across the mode change to exercise the repair
        // boundary even when a fresh open would be denied.
        fs::set_permissions(&path, Permissions::from_mode(mode))?;
        let original = root.path().join("original");
        fs::rename(&path, &original)?;
        fs::create_dir(&path)?;
        fs::set_permissions(&path, Permissions::from_mode(0o750))?;
        assert!(matches!(
            entry.finish(&bound),
            Err(Error::Io {
                action: "verify new directory",
                ..
            })
        ));
        assert_eq!(fs::metadata(&original)?.mode() & 0o777, 0o700);
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o750);
    }
    Ok(())
}

#[test]
fn a_racing_creator_keeps_its_mode_and_cannot_supply_a_link() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
    let path = root.path().join("child");
    let entry = fixture(&parent, &path);
    fs::create_dir(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o750))?;
    let existing = entry.create()?;
    assert_eq!(rustix::fs::fstat(&existing)?.st_mode & 0o777, 0o750);
    let target = root.path().join("target");
    fs::rename(&path, &target)?;
    symlink(&target, &path)?;
    assert!(matches!(entry.create(), Err(Error::Symlink { .. })));
    assert_eq!(fs::metadata(&target)?.mode() & 0o777, 0o750);
    Ok(())
}

#[test]
fn a_different_directory_with_the_expected_mode_fails_verification() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
    let path = root.path().join("child");
    let entry = fixture(&parent, &path);
    fs::create_dir(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o500))?;
    let bound = entry.open()?;
    let original = root.path().join("original");
    fs::rename(&path, &original)?;
    fs::create_dir(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o700))?;
    assert!(matches!(
        entry.finish(&bound),
        Err(Error::Io {
            action: "verify new directory",
            ..
        })
    ));
    assert_eq!(fs::metadata(&original)?.mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o700);
    Ok(())
}

#[test]
fn the_first_inspection_refuses_group_or_other_access_before_mode_repair() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
    let path = root.path().join("child");
    let entry = fixture(&parent, &path);
    fs::create_dir(&path)?;
    for mode in [0o750, 0o701] {
        fs::set_permissions(&path, Permissions::from_mode(mode))?;
        assert!(matches!(
            entry.created(),
            Err(Error::Io {
                action: "validate new directory",
                ..
            })
        ));
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, mode);
    }
    Ok(())
}
