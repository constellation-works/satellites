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
    pub(super) fn trusted_tempdir() -> Result<tempfile::TempDir, Box<dyn std::error::Error>> {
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

#[cfg(unix)]
mod no_follow {
    use cw_fs::Error;
    use cw_fs::dir::{create_private_dir, create_private_dir_no_follow, private_root};
    use std::fs::{self, Permissions};
    use std::io;
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
    use std::path::Path;
    use std::process::{Child, Command, ExitStatus};
    use std::time::{Duration, Instant};

    use super::TestResult;

    // A real child cannot reliably simulate a failed kill or a failed status check.
    trait ChildProcess {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>>;
        fn kill(&mut self) -> io::Result<()>;
    }

    impl ChildProcess for Child {
        fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            Child::try_wait(self)
        }

        fn kill(&mut self) -> io::Result<()> {
            Child::kill(self)
        }
    }

    struct UmaskChild<Process: ChildProcess> {
        child: Process,
        cleanup_timeout: Duration,
        armed: bool,
    }

    impl<Process: ChildProcess> UmaskChild<Process> {
        fn new(child: Process, cleanup_timeout: Duration) -> Self {
            Self {
                child,
                cleanup_timeout,
                armed: true,
            }
        }

        fn poll(&mut self, timeout: Duration) -> io::Result<ExitStatus> {
            let start = Instant::now();
            loop {
                if let Some(status) = self.child.try_wait()? {
                    return Ok(status);
                }
                let remaining = timeout.saturating_sub(start.elapsed());
                if remaining.is_zero() {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "child timed out"));
                }
                std::thread::sleep(remaining.min(Duration::from_millis(5)));
            }
        }

        fn cleanup(&mut self) -> TestResult {
            self.armed = false;
            // Even if kill fails, the child may have exited and still need reaping.
            let kill = self.child.kill();
            let reap = self.poll(self.cleanup_timeout);
            match (kill, reap) {
                (Ok(()), Ok(_)) => Ok(()),
                (Ok(()), Err(err)) => Err(format!("reaping child failed: {err}").into()),
                (Err(err), Ok(_)) => Err(format!("kill failed: {err} (child reaped)").into()),
                (Err(err), Err(reap)) => {
                    Err(format!("kill failed: {err}, reaping child failed: {reap}").into())
                }
            }
        }

        fn check(mut self, mask: &str, timeout: Duration) -> TestResult {
            match self.poll(timeout) {
                Ok(status) => {
                    self.armed = false;
                    assert!(
                        status.success(),
                        "child failed under umask {mask} with {status}"
                    );
                    Ok(())
                }
                Err(err) => {
                    let failure = format!("child under umask {mask}: {err}");
                    match self.cleanup() {
                        Ok(()) => Err(failure.into()),
                        Err(cleanup) => Err(format!("{failure}, cleanup failed: {cleanup}").into()),
                    }
                }
            }
        }
    }

    impl<Process: ChildProcess> Drop for UmaskChild<Process> {
        fn drop(&mut self) {
            // Unwinding must not panic again or start a second cleanup deadline.
            if self.armed
                && let Err(err) = self.cleanup()
            {
                use std::io::Write as _;
                let _ = writeln!(io::stderr().lock(), "umask child cleanup failed: {err}");
            }
        }
    }

    #[test]
    fn umask_child_bounds_cleanup_whether_or_not_termination_succeeds() {
        struct StuckChild {
            fail_check: bool,
            fail_kill: bool,
        }

        impl ChildProcess for StuckChild {
            fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
                if std::mem::take(&mut self.fail_check) {
                    return Err(io::Error::other("status unavailable"));
                }
                Ok(None)
            }

            fn kill(&mut self) -> io::Result<()> {
                if self.fail_kill {
                    return Err(io::Error::other("termination refused"));
                }
                Ok(())
            }
        }

        // Zero budgets still permit one status check each, with no timing race.
        for (fail_check, cause) in [(false, "child timed out"), (true, "status unavailable")] {
            for fail_kill in [false, true] {
                let child = StuckChild {
                    fail_check,
                    fail_kill,
                };
                let guard = UmaskChild::new(child, Duration::ZERO);
                let error = guard.check("777", Duration::ZERO).unwrap_err().to_string();
                assert!(
                    error.starts_with(&format!("child under umask 777: {cause},")),
                    "{error}"
                );
                assert_eq!(
                    error.contains("kill failed: termination refused"),
                    fail_kill,
                    "{error}"
                );
                assert!(
                    error.contains("reaping child failed: child timed out"),
                    "{error}"
                );
            }
        }
    }

    #[test]
    fn umask_child_reaps_on_unwind_without_masking_the_panic() {
        use std::os::unix::process::ExitStatusExt as _;
        use std::sync::atomic::{AtomicBool, Ordering};

        struct WaitingChild<'a> {
            killed: bool,
            reaped: &'a AtomicBool,
        }

        impl ChildProcess for WaitingChild<'_> {
            fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
                if !self.killed {
                    return Ok(None);
                }
                self.reaped.store(true, Ordering::Relaxed);
                Ok(Some(ExitStatus::from_raw(0)))
            }

            fn kill(&mut self) -> io::Result<()> {
                self.killed = true;
                Ok(())
            }
        }

        let reaped = AtomicBool::new(false);
        let panic = std::panic::catch_unwind(|| {
            let child = WaitingChild {
                killed: false,
                reaped: &reaped,
            };
            let _guard = UmaskChild::new(child, Duration::ZERO);
            panic!("fixture unwind");
        })
        .unwrap_err();
        assert_eq!(panic.downcast_ref::<&str>(), Some(&"fixture unwind"));
        assert!(reaped.load(Ordering::Relaxed));
    }

    // An ordinary macOS caller cannot open either mode for repair.
    #[cfg(target_os = "macos")]
    fn refused_mode(case: &Path) -> Option<u32> {
        if rustix::process::geteuid().is_root() {
            return None;
        }
        match case.file_name()?.to_str()? {
            "577" => Some(0o200),
            "777" => Some(0),
            _ => None,
        }
    }

    #[test]
    fn restrictive_umasks_restore_owner_access_or_report_the_unopened_directory() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        for mask in ["000", "477", "177", "377", "577", "777"] {
            let case = root.join(mask);
            fs::create_dir(&case)?;
            let mut command = Command::new("/bin/sh");
            command
                .env_clear()
                .current_dir(&case)
                .env("CW_FS_UMASK_TEST_ROOT", &case)
                .args([
                    "-c",
                    "umask \"$1\" || exit 1; shift; exec \"$@\"",
                    "sh",
                    mask,
                ])
                .arg(std::env::current_exe()?)
                .args(["--ignored", "--exact", "no_follow::create_in_child"]);
            UmaskChild::new(command.spawn()?, Duration::from_secs(1))
                .check(mask, Duration::from_secs(10))?;
            #[cfg(target_os = "macos")]
            if let Some(expected) = refused_mode(&case) {
                let new = case.join("new");
                let mode = fs::symlink_metadata(&new)?.mode() & 0o7777;
                fs::set_permissions(&new, Permissions::from_mode(0o700))?;
                assert_eq!(mode, expected);
                assert!(!new.join("child").try_exists()?);
                continue;
            }
            for path in [case.join("new"), case.join("new/child")] {
                assert_eq!(fs::symlink_metadata(&path)?.mode() & 0o7777, 0o700);
            }
        }
        Ok(())
    }

    #[test]
    #[ignore = "run only in the temporary directory of the umask subprocess"]
    fn create_in_child() -> TestResult {
        let root = std::env::var_os("CW_FS_UMASK_TEST_ROOT").ok_or("missing temporary root")?;
        assert_eq!(std::env::current_dir()?, Path::new(&root));
        let result = create_private_dir_no_follow(Path::new("new/child"));
        #[cfg(target_os = "macos")]
        if refused_mode(Path::new(&root)).is_some() {
            let err = result.expect_err("an unreadable directory needs a descriptor");
            assert!(
                matches!(
                    &err,
                    Error::Io { action: "open new directory", path, source }
                        if path == Path::new("new")
                            && source.kind() == std::io::ErrorKind::PermissionDenied
                ),
                "{err:?}"
            );
            return Ok(());
        }
        result?;
        Ok(())
    }

    #[test]
    fn existing_directories_keep_their_modes_and_files_are_refused() -> TestResult {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let parent = root.join("existing");
        fs::create_dir(&parent)?;
        fs::set_permissions(&parent, Permissions::from_mode(0o750))?;
        create_private_dir_no_follow(&parent)?;
        create_private_dir_no_follow(&parent.join("new"))?;
        assert_eq!(fs::metadata(&parent)?.mode() & 0o7777, 0o750);
        let file = parent.join("file");
        fs::write(&file, b"unchanged")?;
        assert!(create_private_dir_no_follow(&file).is_err());
        assert_eq!(fs::read(&file)?, b"unchanged");
        assert!(create_private_dir_no_follow(&root.join("unused/../other")).is_err());
        assert!(!root.join("unused").exists());
        Ok(())
    }

    #[test]
    fn links_are_refused_only_by_the_opt_in_creator() -> TestResult {
        // private_root checks ancestors before it inspects the final link.
        let temp = super::unix::trusted_tempdir()?;
        let root = temp.path().canonicalize()?;
        let target = root.join("target");
        let link = root.join("link");
        create_private_dir(&target)?;
        symlink(&target, &link)?;
        for path in [link.clone(), link.join("child"), root.join("link/")] {
            assert!(matches!(
                create_private_dir_no_follow(&path),
                Err(Error::Symlink { .. })
            ));
        }
        assert!(!target.join("child").exists());
        create_private_dir(&link.join("child"))?;
        assert!(target.join("child").is_dir());
        let result = private_root(&link, false);
        assert!(matches!(result, Err(Error::Symlink { .. })), "{result:?}");
        let dangling = root.join("dangling");
        symlink(root.join("missing"), &dangling)?;
        assert!(matches!(
            create_private_dir_no_follow(&dangling),
            Err(Error::Symlink { .. })
        ));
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
