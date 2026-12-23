//! Properties of the golden harness and the child command with arbitrary
//! names, contents and parent variables.
//!
//! Each property runs in a child of this test binary whose environment the
//! kit cleared, so the update variable is set only where the property says,
//! and every temporary directory is inside one private root. Every run draws
//! the same cases from a fixed seed.

#![cfg(unix)]
#![allow(clippy::expect_used, reason = "tests assert fixture setup")]
#![expect(
    clippy::disallowed_methods,
    reason = "property fixture: lists and reads the trees it owns and runs its own test binary"
)]

use cw_testkit::{Error, Goldens, TempRoot, UPDATE_VAR};
use proptest::collection::{btree_map, vec};
use proptest::prelude::{Just, any};
use proptest::prop_oneof;
use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseError, TestCaseResult, TestRunner};
use proptest::{prop_assert, prop_assert_eq};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const SEED: u64 = 0x39118;

/// Set on the child that runs a property body.
const INSIDE: &str = "CWTEST_PROPERTY";

fn check<S: Strategy>(cases: u32, strategy: &S, test: impl Fn(S::Value) -> TestCaseResult) {
    let mut runner = TestRunner::new(Config {
        cases,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(error) = runner.run(strategy, test) {
        panic!("property failed with seed {SEED:#x}: {error}");
    }
}

/// Run the ignored test `body` in a child whose temporary directory is inside
/// a private root, and require it to pass.
fn run_body(body: &str, update: bool) {
    let root = TempRoot::new("CWTEST").expect("private root");
    let temp = root.elsewhere("tmp");
    std::fs::create_dir_all(&temp).expect("temporary directory");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o700))
            .expect("owner-only");
    }
    let mut command = root.command(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", body, "--ignored", "--test-threads", "1"])
        .env("TMPDIR", &temp)
        .env(INSIDE, "1");
    if update {
        command.env(UPDATE_VAR, "1");
    }
    let out = command.output().expect("run the property");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{body}: {stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn inside() -> bool {
    std::env::var_os(INSIDE).is_some()
}

/// Golden names: plain parts, `.`, `..`, empty parts, leading and trailing
/// slashes, spaces and text outside ASCII.
fn golden_name() -> impl Strategy<Value = String> {
    let part = prop_oneof![
        4 => "[a-z é.-]{1,8}",
        1 => Just(".".to_owned()),
        1 => Just("..".to_owned()),
        1 => Just(String::new()),
        1 => "\\PC{1,6}",
    ];
    (proptest::bool::weighted(0.1), vec(part, 0..4)).prop_map(|(rooted, parts)| {
        let name = parts.join("/");
        if rooted { format!("/{name}") } else { name }
    })
}

/// Every entry below `dir`, links not followed.
fn entries(dir: &Path, found: &mut BTreeSet<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        found.insert(entry.path());
        if entry.file_type()?.is_dir() {
            entries(&entry.path(), found)?;
        }
    }
    Ok(())
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

#[test]
fn an_update_writes_inside_the_goldens_folder_or_refuses() {
    run_body("update_body", true);
}

#[test]
#[ignore = "run in a child by an_update_writes_inside_the_goldens_folder_or_refuses"]
fn update_body() {
    if !inside() {
        return;
    }
    let strategy = (golden_name(), any::<String>(), any::<bool>());
    check(256, &strategy, |(name, actual, folder_exists)| {
        let root = TempRoot::new("CWTEST").map_err(fail)?;
        // Deep enough that a few `..` parts would still land in the root.
        let outer = root.elsewhere("a/b/c");
        let dir = outer.join("goldens");
        std::fs::create_dir_all(if folder_exists { &dir } else { &outer }).map_err(fail)?;
        let goldens = Goldens::new(&dir);
        prop_assert!(goldens.is_updating());
        let mut before = BTreeSet::new();
        entries(root.path(), &mut before).map_err(fail)?;

        let answer = goldens.check(&name, &actual);

        let mut after = BTreeSet::new();
        entries(root.path(), &mut after).map_err(fail)?;
        prop_assert!(before.is_subset(&after));
        for new in after.difference(&before) {
            prop_assert!(new.starts_with(&dir), "written outside: {}", new.display());
        }
        match answer {
            Ok(()) => {
                let file: PathBuf = dir.join(&name).components().collect();
                prop_assert!(file.starts_with(&dir));
                prop_assert_eq!(std::fs::read_to_string(file).map_err(fail)?, actual);
            }
            Err(Error::InvalidGoldenName { .. }) => prop_assert_eq!(before, after),
            Err(Error::Io { .. }) => {}
            Err(other) => return Err(fail(other)),
        }
        Ok(())
    });
}

#[test]
fn a_comparison_reads_the_golden_exactly_and_writes_nothing() {
    run_body("compare_body", false);
}

#[test]
#[ignore = "run in a child by a_comparison_reads_the_golden_exactly_and_writes_nothing"]
fn compare_body() {
    if !inside() {
        return;
    }
    let strategy = (any::<String>(), any::<String>());
    check(256, &strategy, |(stored, actual)| {
        let root = TempRoot::new("CWTEST").map_err(fail)?;
        let dir = root.elsewhere("goldens");
        std::fs::create_dir_all(&dir).map_err(fail)?;
        std::fs::write(dir.join("out.txt"), &stored).map_err(fail)?;
        let goldens = Goldens::new(&dir);
        goldens.check("out.txt", &stored).map_err(fail)?;
        match goldens.check("out.txt", &actual) {
            Ok(()) => prop_assert_eq!(&actual, &stored),
            Err(Error::GoldenMismatch {
                expected,
                actual: given,
                ..
            }) => {
                prop_assert_eq!(expected, stored.as_str());
                prop_assert_eq!(given, actual.as_str());
            }
            Err(other) => return Err(fail(other)),
        }
        prop_assert_eq!(
            std::fs::read_to_string(dir.join("out.txt")).map_err(fail)?,
            stored
        );
        Ok(())
    });
}

/// Names a parent may hold: the ones the kit sets, common ones and others.
/// Names that steer this test binary or the loader are left out.
fn parent_name() -> impl Strategy<Value = String> {
    let common = proptest::sample::select(vec![
        "HOME",
        "PATH",
        "CWTEST_ROOT",
        "GIT_CEILING_DIRECTORIES",
        "GIT_DIR",
        "NO_COLOR",
        "XDG_CONFIG_HOME",
    ])
    .prop_map(str::to_owned);
    prop_oneof![common, "PARENT_[^=\\x00]{0,10}"]
}

#[test]
fn a_child_gets_only_the_kit_variables_and_the_named_one() {
    run_body("child_body", false);
}

/// With `PARENT` set it is the parent of the child under test; otherwise it
/// starts such parents with arbitrary variables.
#[test]
#[ignore = "run in a child by a_child_gets_only_the_kit_variables_and_the_named_one"]
fn child_body() {
    const PARENT: &str = "CWTEST_PROPERTY_PARENT";
    if !inside() {
        return;
    }
    if std::env::var_os(PARENT).is_some() {
        let root = TempRoot::new("CWTEST").expect("temp root");
        let out = root
            .command("env")
            .env("CWTEST_NAMED", "named")
            .output()
            .expect("run env");
        let text = String::from_utf8(out.stdout).expect("utf-8");
        let seen: BTreeMap<&str, &str> = text
            .lines()
            .map(|line| line.split_once('=').expect("NAME=value"))
            .collect();
        let home = root.home().display().to_string();
        let path = format!("{}:/usr/bin:/bin", root.bin().display());
        let app = root.app_root().display().to_string();
        let ceiling = root.path().canonicalize().expect("canonical root");
        let ceiling = ceiling.parent().expect("parent").display().to_string();
        let expected = BTreeMap::from([
            ("HOME", home.as_str()),
            ("PATH", path.as_str()),
            ("CWTEST_ROOT", app.as_str()),
            ("CWTEST_NAMED", "named"),
            ("GIT_CEILING_DIRECTORIES", ceiling.as_str()),
        ]);
        assert_eq!(seen, expected);
        return;
    }
    let strategy = btree_map(parent_name(), "[^\\x00]{0,16}", 0..12);
    check(32, &strategy, |variables| {
        let root = TempRoot::new("CWTEST").map_err(fail)?;
        let out = root
            .command(std::env::current_exe().map_err(fail)?)
            .args(["--exact", "child_body", "--ignored", "--test-threads", "1"])
            .envs(&variables)
            .env("TMPDIR", std::env::temp_dir())
            .env(INSIDE, "1")
            .env(PARENT, "1")
            .output()
            .map_err(fail)?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        prop_assert!(
            out.status.success() && stdout.contains("1 passed"),
            "{}{}",
            stdout,
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    });
}
