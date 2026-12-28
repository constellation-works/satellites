//! Directories and inspection through the public API, on temporary roots.

#![expect(
    clippy::disallowed_methods,
    reason = "dir fixture: sets and reads raw modes to build the states cw-fs must accept or refuse"
)]

#[cfg(unix)]
mod unix {
    use cw_fs::dir::private_root;
    use cw_fs::{Error, inspect_dir, inspect_file, write_atomic};
    use std::fs::{Permissions, set_permissions};
    use std::io::Write as _;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    use std::path::Path;

    use super::{TestResult, private_tempdir};

    /// Every group and other bit, alone.
    const LOOSE_BITS: [u32; 6] = [0o040, 0o020, 0o010, 0o004, 0o002, 0o001];

    // Ignore TMPDIR: its ancestors can belong to unrelated users. CI must
    // provide a trusted /tmp so both diagnostic branches actually run.
    fn diagnostic_tempdir() -> Result<Option<tempfile::TempDir>, Box<dyn std::error::Error>> {
        let dir = match trusted_tempdir() {
            Ok(dir) => dir,
            Err(err) if std::env::var_os("CI").is_none() => {
                writeln!(
                    std::io::stderr().lock(),
                    "private_root diagnostic fixture unavailable: {err}"
                )?;
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        // The fixture is usable, so a refusal here is private_root's failure.
        let path = dir.path().canonicalize()?;
        assert_eq!(private_root(&path, false)?, Some(path));
        Ok(Some(dir))
    }

    // Judge the fixture with std alone: asking private_root, which is under
    // test, would turn its wrong refusals into skips.
    fn trusted_tempdir() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir_in("/tmp")?;
        set_permissions(dir.path(), Permissions::from_mode(0o700))?;
        let path = dir.path().canonicalize()?;
        let uid = rustix::process::geteuid().as_raw();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
            return Err(format!("no owner-only directory at {}", path.display()).into());
        }
        for ancestor in path.ancestors().skip(1) {
            let meta = std::fs::symlink_metadata(ancestor)?;
            let foreign = meta.uid() != 0 && meta.uid() != uid;
            let shared = meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0;
            if foreign || shared || !meta.is_dir() {
                return Err(format!("untrusted ancestor {}", ancestor.display()).into());
            }
        }
        Ok(dir)
    }

    fn assert_refused_with_fix(
        result: Result<bool, Error>,
        path: &Path,
        want_mode: u32,
        fix: &str,
    ) -> TestResult {
        let err = result.err().ok_or("loose state was accepted")?;
        let message = err.to_string();
        assert!(
            matches!(err, Error::Permissions { mode, .. } if mode == want_mode),
            "got {err:?}"
        );
        // `--` ends the options before the mode; the path is one shell word.
        let chmod = format!("fix with: chmod -- {fix} '{}'", path.display());
        assert!(
            message.ends_with(&chmod),
            "{message:?} does not end with {chmod:?}"
        );
        Ok(())
    }

    fn refusal(ancestor: &Path) -> Result<String, Box<dyn std::error::Error>> {
        let err = private_root(&ancestor.join("store"), false)
            .err()
            .ok_or("unsafe ancestor accepted")?;
        let Error::Io { path, source, .. } = err else {
            return Err(format!("unexpected error: {err}").into());
        };
        assert_eq!(path, ancestor);
        assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
        Ok(source.to_string())
    }

    #[test]
    fn private_root_explains_unsafe_ancestors_and_accepts_sticky_directories() -> TestResult {
        let Some(dir) = diagnostic_tempdir()? else {
            return Ok(());
        };
        let parent = dir.path().canonicalize()?.join("root");
        cw_fs::create_private_dir(&parent)?;
        let root = parent.join("store");
        assert_eq!(private_root(&root, true)?, Some(root.clone()));

        for mode in [0o775, 0o707] {
            set_permissions(&parent, Permissions::from_mode(mode))?;
            let message = refusal(&parent)?;
            assert!(message.contains(&format!("{mode:04o}")), "{message}");
            assert!(message.contains("other users can write"), "{message}");
            assert!(message.contains("chmod go-w"), "{message}");

            set_permissions(&parent, Permissions::from_mode(mode | 0o1000))?;
            assert_eq!(private_root(&root, false)?, Some(root.clone()));
        }
        Ok(())
    }

    #[test]
    fn private_root_identifies_a_file_in_place_of_a_directory() -> TestResult {
        let Some(dir) = diagnostic_tempdir()? else {
            return Ok(());
        };
        let file = dir.path().canonicalize()?.join("root/file");
        cw_fs::create_private_dir(&dir.path().join("root"))?;
        write_atomic(&file, b"data")?;
        let message = refusal(&file)?;
        assert!(message.contains("not a directory"), "{message}");
        Ok(())
    }

    #[test]
    fn a_symlinked_directory_is_refused_even_when_it_leads_to_a_private_one() -> TestResult {
        use cw_fs::list;
        let dir = private_tempdir()?;
        let root = dir.path().join("root");
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&root, &link)?;
        let err = inspect_dir(&link)
            .err()
            .ok_or("a linked directory passed")?;
        assert!(matches!(err, Error::Symlink { .. }), "got {err:?}");
        let err = list(&link).err().ok_or("a linked directory was listed")?;
        assert!(matches!(err, Error::Symlink { .. }), "got {err:?}");
        let dangling = dir.path().join("dangling");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling)?;
        let err = inspect_dir(&dangling)
            .err()
            .ok_or("a dangling link passed")?;
        assert!(matches!(err, Error::Symlink { .. }), "got {err:?}");
        Ok(())
    }

    #[test]
    fn a_symlinked_directory_spelled_with_a_trailing_separator_is_refused() -> TestResult {
        use cw_fs::list;
        let dir = private_tempdir()?;
        std::os::unix::fs::symlink(dir.path().join("root"), dir.path().join("link"))?;
        std::os::unix::fs::symlink(dir.path().join("nowhere"), dir.path().join("dangling"))?;
        let link = Path::new(dir.path()).join("link/");
        let err = inspect_dir(&link).err().ok_or("link/ passed")?;
        assert!(matches!(err, Error::Symlink { .. }), "got {err:?}");
        let err = list(&link).err().ok_or("link/ was listed")?;
        assert!(matches!(err, Error::Symlink { .. }), "got {err:?}");
        let dangling = Path::new(dir.path()).join("dangling/");
        let err = inspect_dir(&dangling).err().ok_or("dangling/ passed")?;
        assert!(matches!(err, Error::Symlink { .. }), "got {err:?}");
        Ok(())
    }

    #[test]
    fn inspect_file_refuses_any_group_or_other_bit_with_its_chmod() -> TestResult {
        let dir = private_tempdir()?;
        let path = dir.path().join("root").join("data");
        write_atomic(&path, b"{}")?;
        for bit in LOOSE_BITS {
            set_permissions(&path, Permissions::from_mode(0o600 | bit))?;
            assert_refused_with_fix(inspect_file(&path), &path, 0o600 | bit, "600")?;
        }
        set_permissions(&path, Permissions::from_mode(0o600))?;
        assert!(inspect_file(&path)?);
        Ok(())
    }

    #[test]
    fn inspect_dir_refuses_any_group_or_other_bit_with_its_chmod() -> TestResult {
        let dir = private_tempdir()?;
        let root = dir.path().join("root");
        for bit in LOOSE_BITS {
            set_permissions(&root, Permissions::from_mode(0o700 | bit))?;
            let result = inspect_dir(&root);
            set_permissions(&root, Permissions::from_mode(0o700))?;
            assert_refused_with_fix(result, &root, 0o700 | bit, "700")?;
        }
        assert!(inspect_dir(&root)?);
        Ok(())
    }
}

use cw_fs::{create_private_dir, inspect_dir, inspect_file, list, write_atomic};
use std::sync::atomic::{AtomicBool, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A temporary directory that is owner-only whatever the umask.
fn private_tempdir() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    create_private_dir(&dir.path().join("root"))?;
    Ok(dir)
}

#[test]
fn list_is_sorted_and_skips_finder_files() -> TestResult {
    let dir = private_tempdir()?;
    let root = dir.path().join("root");
    for name in ["b", ".DS_Store", "a", "._a", "c"] {
        write_atomic(&root.join(name), b"x")?;
    }
    assert_eq!(list(&root)?, ["a", "b", "c"]);
    Ok(())
}

#[test]
fn list_reads_an_absent_directory_as_empty_without_creating_it() -> TestResult {
    let dir = private_tempdir()?;
    let absent = dir.path().join("root").join("absent");
    assert!(list(&absent)?.is_empty());
    assert!(!absent.exists(), "listing created the directory");
    Ok(())
}

#[test]
fn inspect_returns_false_for_an_absent_path() -> TestResult {
    let dir = private_tempdir()?;
    let root = dir.path().join("root");
    assert!(!inspect_dir(&root.join("absent"))?);
    assert!(!inspect_file(&root.join("absent"))?);
    assert!(inspect_dir(&root)?);
    Ok(())
}

/// The check finds the directory, and it can be gone by the time it is
/// opened. The two are raced many times.
#[test]
fn list_reads_a_directory_removed_while_it_lists_as_empty() -> TestResult {
    let dir = private_tempdir()?;
    let target = dir.path().join("root").join("passing");
    let done = AtomicBool::new(false);

    let failure = std::thread::scope(|scope| {
        scope.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                let _made = create_private_dir(&target);
                let _removed = std::fs::remove_dir(&target);
            }
        });
        let failure = (0..50_000).find_map(|_| list(&target).err());
        done.store(true, Ordering::Relaxed);
        failure
    });

    assert!(failure.is_none(), "{failure:?}");
    Ok(())
}
