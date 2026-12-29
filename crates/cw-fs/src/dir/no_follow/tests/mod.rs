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
fn the_unreadable_fallback_does_not_follow_a_link_after_inspection() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
    let path = root.path().join("child");
    let entry = fixture(&parent, &path);
    let target = root.path().join("target");
    fs::create_dir(&target)?;
    fs::set_permissions(&target, Permissions::from_mode(0o750))?;
    fs::create_dir(&path)?;
    fs::set_permissions(&path, Permissions::from_mode(0o200))?;
    let before = rustix::fs::statat(&parent, entry.name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW)?;
    entry.validate(&before)?;
    fs::remove_dir(&path)?;
    symlink(&target, &path)?;
    assert!(matches!(
        entry.restore_by_name(&before),
        Err(Error::Symlink { .. })
    ));
    assert_eq!(fs::metadata(&target)?.mode() & 0o777, 0o750);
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

#[cfg(target_os = "macos")]
#[test]
fn the_by_name_fallback_refuses_readable_or_searchable_modes() -> TestResult {
    let root = tempfile::tempdir()?;
    let parent = rustix::fs::open(root.path(), OPEN, Mode::empty())?;
    let path = root.path().join("child");
    let entry = fixture(&parent, &path);
    fs::create_dir(&path)?;
    for mode in [0o100, 0o300, 0o400, 0o500, 0o600, 0o700] {
        fs::set_permissions(&path, Permissions::from_mode(mode))?;
        assert!(matches!(
            entry.unreadable(),
            Err(Error::Io {
                action: "open new directory",
                ..
            })
        ));
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, mode);
    }
    Ok(())
}
