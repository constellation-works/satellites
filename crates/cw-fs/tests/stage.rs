//! Private directory transactions through their public API.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "fixtures create unsafe filesystem entries, including a FIFO"
)]

use cw_fs::{
    Cap, Error, PublishError, create_private_dir, inspect_dir, read, read_consistent, remove,
    stage_copy, write_atomic,
};
use std::io;
use std::num::NonZeroUsize;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Pair = (Vec<u8>, Vec<u8>);

struct Tree {
    _root: tempfile::TempDir,
    live: PathBuf,
}

impl Tree {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let root = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let live = std::fs::canonicalize(root.path())?.join("live");
        create_private_dir(&live.join("nested"))?;
        write_atomic(&live.join("value"), b"old")?;
        write_atomic(&live.join("nested/archive"), b"old")?;
        Ok(Self { _root: root, live })
    }
}

#[test]
fn stage_is_private_and_detached_until_exchange() -> TestResult {
    let tree = Tree::new()?;
    let stage = stage_copy(&tree.live)?;
    let sibling = stage.path().to_path_buf();
    assert_eq!(sibling.parent(), tree.live.parent());
    assert_eq!(pair(&sibling)?, (b"old".to_vec(), b"old".to_vec()));
    assert_ne!(
        std::fs::metadata(tree.live.join("value"))?.ino(),
        std::fs::metadata(sibling.join("value"))?.ino()
    );
    assert_eq!(std::fs::metadata(&sibling)?.mode() & 0o777, 0o700);
    assert_eq!(
        std::fs::metadata(sibling.join("value"))?.mode() & 0o777,
        0o600
    );

    write_atomic(&sibling.join("value"), b"new")?;
    remove(&sibling.join("nested/archive"))?;
    write_atomic(&sibling.join("nested/new"), b"new")?;
    assert_eq!(pair(&tree.live)?, (b"old".to_vec(), b"old".to_vec()));
    stage.publish()?;

    assert_eq!(read(&tree.live.join("value"), Cap::bytes(3))?, b"new");
    assert_eq!(read(&tree.live.join("nested/new"), Cap::bytes(3))?, b"new");
    assert!(read(&tree.live.join("nested/archive"), Cap::bytes(3)).is_err());
    assert!(!inspect_dir(&sibling)?);
    Ok(())
}

#[test]
fn drop_and_failed_publish_leave_the_old_tree() -> TestResult {
    let tree = Tree::new()?;
    let stage = stage_copy(&tree.live)?;
    let dropped = stage.path().to_path_buf();
    drop(stage);
    assert!(!inspect_dir(&dropped)?);

    let stage = stage_copy(&tree.live)?;
    let refused = stage.path().to_path_buf();
    symlink(&tree.live, refused.join("nested/link"))?;

    assert!(matches!(
        stage.publish(),
        Err(PublishError::BeforeExchange(Error::Symlink { .. }))
    ));
    assert_eq!(pair(&tree.live)?, (b"old".to_vec(), b"old".to_vec()));
    assert!(!inspect_dir(&refused)?);
    Ok(())
}

#[test]
fn two_stages_do_not_overwrite_a_newer_generation() -> TestResult {
    let tree = Tree::new()?;
    let stale = stage_copy(&tree.live)?;
    let replacement = stage_copy(&tree.live)?;
    assert_ne!(stale.path(), replacement.path());
    write_atomic(&replacement.path().join("value"), b"new")?;
    replacement.publish()?;

    assert!(matches!(
        stale.publish(),
        Err(PublishError::BeforeExchange(_))
    ));
    assert_eq!(read(&tree.live.join("value"), Cap::bytes(3))?, b"new");
    Ok(())
}

#[test]
fn staged_name_replacement_is_never_cleaned_as_ours() -> TestResult {
    let tree = Tree::new()?;
    let stage = stage_copy(&tree.live)?;
    std::fs::rename(stage.path(), tree.live.with_file_name("relocated"))?;
    create_private_dir(stage.path())?;
    write_atomic(&stage.path().join("other"), b"untouched")?;
    let other = stage.path().join("other");

    assert!(matches!(
        stage.publish(),
        Err(PublishError::BeforeExchange(_))
    ));
    assert_eq!(read(&other, Cap::bytes(9))?, b"untouched");
    assert_eq!(pair(&tree.live)?, (b"old".to_vec(), b"old".to_vec()));
    Ok(())
}

#[test]
fn rejects_links_special_files_and_non_private_paths() -> TestResult {
    let tree = Tree::new()?;
    let parent = tree.live.parent().ok_or("missing fixture parent")?;
    let loose = parent.join("loose");
    create_private_dir(&loose.join("live"))?;
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o750))?;
    assert!(matches!(
        stage_copy(&loose.join("live")),
        Err(Error::Permissions { .. })
    ));
    assert!(matches!(
        stage_copy(&loose.join("../live")),
        Err(Error::Io { .. })
    ));

    let link = parent.join("link");
    symlink(parent, &link)?;
    let nested_link = parent.join("linked-live");
    symlink(&tree.live, &nested_link)?;
    assert!(matches!(
        stage_copy(&nested_link.join("")),
        Err(Error::Symlink { .. })
    ));
    assert!(matches!(
        stage_copy(&link.join("live")),
        Err(Error::Symlink { .. })
    ));
    assert!(matches!(
        stage_copy(&link.join("live/nested")),
        Err(Error::Symlink { .. })
    ));

    let value = tree.live.join("value");
    std::fs::set_permissions(&value, std::fs::Permissions::from_mode(0o640))?;
    assert!(matches!(
        stage_copy(&tree.live),
        Err(Error::Permissions { .. })
    ));
    std::fs::set_permissions(&value, std::fs::Permissions::from_mode(0o600))?;

    let alias = parent.join("alias");
    std::fs::hard_link(&value, &alias)?;
    assert!(matches!(stage_copy(&tree.live), Err(Error::Io { .. })));
    std::fs::remove_file(alias)?;

    let fifo = tree.live.join("nested/fifo");
    assert!(
        Command::new("mkfifo")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .arg(&fifo)
            .status()?
            .success()
    );
    assert!(matches!(
        stage_copy(&tree.live),
        Err(Error::NotRegular { .. })
    ));
    std::fs::remove_file(fifo)?;

    symlink(&value, tree.live.join("nested/link"))?;
    assert!(matches!(stage_copy(&tree.live), Err(Error::Symlink { .. })));
    Ok(())
}

#[test]
fn retries_a_mixed_success_and_a_mid_read_error() -> TestResult {
    for fail_first in [false, true] {
        let tree = Tree::new()?;
        let stage = stage_copy(&tree.live)?;
        write_atomic(&stage.path().join("value"), b"new")?;
        write_atomic(&stage.path().join("nested/archive"), b"new")?;
        let mut stage = Some(stage);
        let mut called = 0;
        let answer = read_consistent(&tree.live, NonZeroUsize::new(2).ok_or("zero")?, |live| {
            called += 1;
            let first = read(&live.join("value"), Cap::bytes(3))?;
            if let Some(stage) = stage.take() {
                stage.publish()?;
                if fail_first {
                    return Ok((first, read(&live.join("absent"), Cap::bytes(3))?));
                }
            }
            Ok::<_, Box<dyn std::error::Error>>((
                first,
                read(&live.join("nested/archive"), Cap::bytes(3))?,
            ))
        })?;

        assert_eq!(called, 2);
        assert_eq!(answer, (b"new".to_vec(), b"new".to_vec()));
    }
    Ok(())
}

#[test]
fn read_preserves_a_current_error_and_bounds_stale_attempts() -> TestResult {
    let tree = Tree::new()?;
    let result = read_consistent(&tree.live, NonZeroUsize::MIN, |live| {
        read(&live.join("missing"), Cap::bytes(3))
    });
    assert!(
        matches!(result, Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound)
    );

    let stage = stage_copy(&tree.live)?;
    let mut stage = Some(stage);
    let result = read_consistent(&tree.live, NonZeroUsize::MIN, |live| {
        stage.take().ok_or("unexpected retry")?.publish()?;
        Ok::<_, Box<dyn std::error::Error>>(pair(live)?)
    });
    let error = result
        .err()
        .ok_or("stale read succeeded")?
        .downcast::<Error>()?;
    assert!(
        matches!(*error, Error::Io { source, .. } if source.kind() == io::ErrorKind::WouldBlock)
    );
    Ok(())
}

fn pair(path: &Path) -> cw_fs::Result<Pair> {
    Ok((
        read(&path.join("value"), Cap::bytes(3))?,
        read(&path.join("nested/archive"), Cap::bytes(3))?,
    ))
}
