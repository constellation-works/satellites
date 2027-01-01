//! Failures that a test host cannot be made to produce through the public API.

use std::io;
use std::path::Path;

use super::{RenameError, rename_with};
use crate::error::Error;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn answers(
    errno: rustix::io::Errno,
    from: &Path,
    to: &Path,
) -> std::result::Result<(), RenameError> {
    rename_with(from, to, |_from, _to| Err(errno.into()), |_path| Ok(()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn a_filesystem_without_the_rename_is_told_apart_from_a_wrong_request()
-> Result<(), Box<dyn std::error::Error>> {
    use rustix::io::Errno;
    let root = tempfile::tempdir()?;
    let from = root.path().join("from");
    crate::create_private_dir(&from.join("nested"))?;
    let free = root.path().join("to");

    // These two mean it whatever the names are.
    for to in [&free, &from.join("in")] {
        for errno in [Errno::NOSYS, Errno::NOTSUP] {
            let result = answers(errno, &from, to);
            assert!(
                matches!(&result, Err(RenameError::Unsupported { path, source })
                    if path == to && Errno::from_io_error(source) == Some(errno)),
                "{errno:?}: {result:?}"
            );
        }
    }

    // Only Linux says `EINVAL` for a flag that the filesystem lacks.
    // A link is renamed itself, so a name in what it points to is no loop.
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&from, &link)?;
    for (source, to) in [(&from, &free), (&link, &from.join("in"))] {
        let result = answers(Errno::INVAL, source, to);
        let expected = if cfg!(target_os = "linux") {
            matches!(result, Err(RenameError::Unsupported { .. }))
        } else {
            matches!(result, Err(RenameError::NotRenamed(_)))
        };
        assert!(expected, "{result:?}");
    }
    for inside in [from.join("in"), from.join("nested/in")] {
        let result = answers(Errno::INVAL, &from, &inside);
        assert!(
            matches!(result, Err(RenameError::NotRenamed(Error::Io { .. }))),
            "{result:?}"
        );
    }
    Ok(())
}

#[test]
fn a_failed_flush_says_that_the_rename_happened() {
    let flushes = std::cell::RefCell::new(Vec::new());
    let run = |from: &str, to: &str, fails: &str| {
        flushes.borrow_mut().clear();
        rename_with(
            Path::new(from),
            Path::new(to),
            |_from, _to| Ok(()),
            |path| {
                flushes.borrow_mut().push(path.to_path_buf());
                if path == Path::new(fails) {
                    return Err(Error::io("sync directory", path, io::Error::other("full")));
                }
                Ok(())
            },
        )
    };

    assert!(matches!(
        run("a/from", "a/to", "a/to"),
        Err(RenameError::Unsynced(_))
    ));
    assert!(matches!(
        run("a/from", "b/to", "a/from"),
        Err(RenameError::Unsynced(_))
    ));
    assert!(run("a/from", "b/to", "").is_ok());
    assert_eq!(*flushes.borrow(), [Path::new("b/to"), Path::new("a/from")]);
    assert!(run("a/from", "a/to", "").is_ok());
    assert_eq!(*flushes.borrow(), [Path::new("a/to")]);
}

#[test]
fn nothing_is_flushed_when_nothing_was_renamed() {
    let result = rename_with(
        Path::new("from"),
        Path::new("to"),
        |_from, _to| Err(io::ErrorKind::PermissionDenied.into()),
        |_path| Err(Error::io("sync directory", "", io::Error::other("called"))),
    );
    assert!(
        matches!(&result, Err(RenameError::NotRenamed(Error::Io { action: "rename", path, .. }))
            if path == Path::new("from")),
        "{result:?}"
    );
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[test]
fn another_platform_always_says_unsupported() {
    for to in ["to", "from/in"] {
        let result = super::rename_new(Path::new("from"), Path::new(to));
        assert!(
            matches!(result, Err(RenameError::Unsupported { .. })),
            "{result:?}"
        );
    }
}
