//! Fault injection at the boundary between exchange and durability confirmation.

#![expect(
    clippy::disallowed_methods,
    reason = "fixtures resolve the temporary path and run an isolated interruption worker"
)]

use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::Command;

use super::stage_copy;
use crate::{Cap, PublishError, create_private_dir, read, write_atomic};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn failed_parent_sync_preserves_both_generations() -> TestResult {
    let root = private_tempdir()?;
    let live = std::fs::canonicalize(root.path())?.join("live");
    create_private_dir(&live)?;
    write_atomic(&live.join("value"), b"old")?;
    let staged = stage_copy(&live)?;
    let sibling = staged.path().to_path_buf();
    write_atomic(&sibling.join("value"), b"new")?;

    let result = staged.publish_with(|_parent| Err(io::Error::other("injected sync failure")));

    assert!(
        matches!(result, Err(PublishError::AfterExchange(_))),
        "{result:?}"
    );
    assert_eq!(read(&live.join("value"), Cap::bytes(3))?, b"new");
    assert_eq!(read(&sibling.join("value"), Cap::bytes(3))?, b"old");
    Ok(())
}

#[test]
fn interruption_before_and_just_after_exchange_leaves_a_complete_tree() -> TestResult {
    for (phase, expected) in [("before", b"old"), ("after", b"new")] {
        let root = private_tempdir()?;
        let live = std::fs::canonicalize(root.path())?.join("live");
        create_private_dir(&live)?;
        for name in ["brief", "archive"] {
            write_atomic(&live.join(name), b"old")?;
        }

        let exit = Command::new(std::env::current_exe()?)
            .env_clear()
            .env("CW_STAGE_TEST_LIVE", &live)
            .env("CW_STAGE_TEST_PHASE", phase)
            .args([
                "--exact",
                "dir::stage::platform::tests::interruption_worker",
                "--ignored",
            ])
            .status()?;
        assert_eq!(exit.code(), Some(73));

        for name in ["brief", "archive"] {
            assert_eq!(read(&live.join(name), Cap::bytes(3))?, expected);
        }
    }
    Ok(())
}

#[test]
#[ignore = "run by the interruption test with a private fixture"]
fn interruption_worker() -> TestResult {
    let live = std::env::var_os("CW_STAGE_TEST_LIVE").ok_or("missing fixture path")?;
    let phase = std::env::var("CW_STAGE_TEST_PHASE")?;
    let stage = stage_copy(Path::new(&live))?;
    write_atomic(&stage.path().join("brief"), b"new")?;
    if phase == "before" {
        std::process::exit(73);
    }
    write_atomic(&stage.path().join("archive"), b"new")?;
    stage.publish_with(|_parent| std::process::exit(73))?;
    Err("interruption hook did not run".into())
}

fn private_tempdir() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
}
