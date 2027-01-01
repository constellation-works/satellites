//! The environment helper, through the public API: what a child actually
//! receives, read back with `env`.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "env fixture: the isolated helper reads where to write, and the test reads what it \
        wrote"
)]

mod support;

use cw_supervise::env::{self, Allow};
use cw_supervise::{End, Run};
use std::ffi::OsString;
use std::process::Command;
use std::time::Duration;

use support::TestResult;

/// Set for the isolated helper: the file it writes the child's environment to.
const RESULT: &str = "CW_SUPERVISE_ENV_RESULT";

/// What `/usr/bin/env` prints when run with `command`'s environment, as
/// sorted lines.
fn child_env(command: Command) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let outcome = Run::new(command, Duration::from_secs(10)).run()?;
    if !matches!(outcome.end, End::Exited(status) if status.success()) {
        return Err(format!("env failed: {outcome:?}").into());
    }
    let mut lines: Vec<String> = String::from_utf8(outcome.stdout.bytes)?
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort();
    Ok(lines)
}

#[test]
fn allow_passes_only_the_named_variables_that_are_set() -> TestResult {
    let root = tempfile::tempdir()?;
    let result = root.path().join("child-env");
    // `env::allow` reads this process's environment, so the test harness is
    // run again as a helper whose whole environment is set here.
    let mut helper = Command::new(std::env::current_exe()?);
    helper
        .args(["--exact", "allow_helper", "--ignored"])
        .env_clear()
        .env("HOME", root.path())
        .env("PATH", "/usr/bin:/bin")
        .env("CW_SUPERVISE_TEST_UNLISTED", "kept back")
        .env(RESULT, &result);

    let outcome = Run::new(helper, Duration::from_secs(30)).run()?;

    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    assert_eq!(std::fs::read_to_string(result)?, "PATH=/usr/bin:/bin");
    Ok(())
}

/// Entry point of the helper `allow_passes_only_the_named_variables_that_are_set`
/// starts.
#[test]
#[ignore = "entry point for the isolated allowlist helper"]
fn allow_helper() -> TestResult {
    let Some(result) = std::env::var_os(RESULT) else {
        return Ok(());
    };
    let mut command = Command::new("/usr/bin/env");
    env::allow(&mut command, &["PATH", "CW_SUPERVISE_TEST_NEVER_SET"]);
    std::fs::write(result, child_env(command)?.join("\n"))?;
    Ok(())
}

#[test]
fn a_denied_prefix_is_never_passed() -> TestResult {
    let snapshot = [
        ("KEEP", "1"),
        ("ORBIT_TASK", "2"),
        ("TOOL_SECRET", "3"),
        ("TOOL_ROOT", "4"),
        ("ORBIT_TOOL_X", "5"),
        ("OTHER", "6"),
    ]
    .map(|(name, value)| (OsString::from(name), OsString::from(value)));

    let mut command = Command::new("/usr/bin/env");
    Allow::names(["KEEP", "TOOL_SECRET"])
        .prefix("ORBIT_")
        .deny_prefix("TOOL_")
        .apply_from(&mut command, snapshot);

    // TOOL_SECRET is named and still denied; ORBIT_TOOL_X does not start
    // with the denied prefix.
    assert_eq!(
        child_env(command)?,
        ["KEEP=1", "ORBIT_TASK=2", "ORBIT_TOOL_X=5"]
    );
    Ok(())
}

#[test]
fn an_empty_prefix_passes_nothing_and_denies_everything() -> TestResult {
    let snapshot = || {
        [("KEEP", "1"), ("OTHER", "2")]
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
    };

    let mut command = Command::new("/usr/bin/env");
    Allow::names(["KEEP"])
        .prefix("")
        .apply_from(&mut command, snapshot());
    assert_eq!(child_env(command)?, ["KEEP=1"]);

    let mut command = Command::new("/usr/bin/env");
    Allow::names(["KEEP"])
        .deny_prefix("")
        .apply_from(&mut command, snapshot());
    assert_eq!(child_env(command)?, [""; 0]);
    Ok(())
}
