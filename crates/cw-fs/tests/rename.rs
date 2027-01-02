//! Renaming to a free name through the public API.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "fixtures create what the new name can hold and compare it afterwards"
)]

use cw_fs::{RenameError, rename_new};
use std::fs::{self, Permissions};
use std::io;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::sync::Barrier;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A prepared directory in one that other users can read and enter.
fn prepared() -> io::Result<(tempfile::TempDir, PathBuf)> {
    let root = tempfile::tempdir()?;
    fs::set_permissions(root.path(), Permissions::from_mode(0o775))?;
    let from = root.path().join("from");
    fs::create_dir(&from)?;
    fs::set_permissions(&from, Permissions::from_mode(0o755))?;
    fs::write(from.join("value"), b"new")?;
    Ok((root, from))
}

fn inode(path: &Path) -> io::Result<u64> {
    Ok(fs::symlink_metadata(path)?.ino())
}

#[test]
fn a_free_name_takes_the_whole_directory() -> TestResult {
    let (root, from) = prepared()?;
    let before = inode(&from)?;
    let to = root.path().join("to");
    rename_new(&from, &to)?;
    assert!(!from.exists());
    assert_eq!(inode(&to)?, before);
    assert_eq!(fs::read(to.join("value"))?, b"new");
    assert_eq!(fs::metadata(&to)?.mode() & 0o777, 0o755);

    // Into another directory, through a link above the name.
    fs::create_dir(root.path().join("other"))?;
    symlink("other", root.path().join("link"))?;
    rename_new(&to, &root.path().join("link/moved"))?;
    assert_eq!(inode(&root.path().join("other/moved"))?, before);
    Ok(())
}

#[test]
fn a_taken_name_is_refused_and_nothing_changes() -> TestResult {
    let (root, from) = prepared()?;
    let at = |name: &str| root.path().join(name);
    fs::create_dir(at("empty"))?;
    fs::create_dir(at("full"))?;
    fs::write(at("full/value"), b"old")?;
    fs::write(at("file"), b"old")?;
    symlink("full", at("link"))?;
    symlink("nowhere", at("dangling"))?;
    let source = inode(&from)?;

    for name in ["empty", "full", "file", "link", "dangling"] {
        let to = at(name);
        let before = inode(&to)?;
        let result = rename_new(&from, &to);
        assert!(
            matches!(&result, Err(RenameError::Occupied { path }) if *path == to),
            "{name}: {result:?}"
        );
        assert_eq!(inode(&to)?, before, "{name}");
        assert_eq!(inode(&from)?, source, "{name}");
    }
    assert_eq!(fs::read_dir(at("empty"))?.count(), 0);
    assert_eq!(fs::read(at("full/value"))?, b"old");
    assert_eq!(fs::read(at("file"))?, b"old");
    assert_eq!(fs::read_link(at("dangling"))?, Path::new("nowhere"));
    assert_eq!(fs::read(from.join("value"))?, b"new");
    Ok(())
}

#[cfg(target_os = "linux")]
#[test]
fn on_linux_the_source_itself_is_a_taken_name() -> TestResult {
    let (_root, from) = prepared()?;
    let source = inode(&from)?;
    let result = rename_new(&from, &from);
    assert!(
        matches!(&result, Err(RenameError::Occupied { path }) if *path == from),
        "{result:?}"
    );
    assert_eq!(inode(&from)?, source);
    assert_eq!(fs::read(from.join("value"))?, b"new");
    Ok(())
}

#[test]
fn another_failure_is_not_a_taken_name_or_a_missing_feature() -> TestResult {
    let (root, from) = prepared()?;
    for (source, to) in [
        (root.path().join("missing"), root.path().join("to")),
        (from.clone(), root.path().join("missing/to")),
        (from.clone(), from.join("inside")),
    ] {
        let result = rename_new(&source, &to);
        assert!(
            matches!(result, Err(RenameError::NotRenamed(_))),
            "{}: {result:?}",
            to.display()
        );
    }
    assert_eq!(fs::read(from.join("value"))?, b"new");
    Ok(())
}

#[test]
fn of_many_at_once_exactly_one_gets_the_name() -> TestResult {
    const RACERS: usize = 8;
    for _round in 0..50 {
        let root = tempfile::tempdir()?;
        let to = root.path().join("to");
        let sources: Vec<_> = (0..RACERS)
            .map(|racer| root.path().join(format!("from-{racer}")))
            .collect();
        for source in &sources {
            fs::create_dir(source)?;
        }
        let start = Barrier::new(RACERS);
        let results: Vec<_> = std::thread::scope(|scope| {
            let racers: Vec<_> = sources
                .iter()
                .map(|source| {
                    scope.spawn(|| {
                        start.wait();
                        rename_new(source, &to)
                    })
                })
                .collect();
            racers.into_iter().map(|racer| racer.join()).collect()
        });
        let mut won = 0;
        for (source, result) in sources.iter().zip(results) {
            match result.map_err(|_panic| "a racer panicked")? {
                Ok(()) => {
                    won += 1;
                    assert!(!source.exists());
                }
                Err(RenameError::Occupied { .. }) => assert!(source.exists()),
                Err(error) => return Err(error.into()),
            }
        }
        assert_eq!(won, 1);
    }
    Ok(())
}
