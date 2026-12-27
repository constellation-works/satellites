//! Properties of argument building with arbitrary revision, path and value
//! text, through the public API. No Git process is started.
//!
//! Every run draws the same cases from a fixed seed.

#![cfg(any(target_os = "linux", target_os = "macos"))]

use cw_git::{Call, Error, Git, Rev};
use proptest::collection::vec;
use proptest::sample::select;
use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseResult, TestRunner};
use proptest::{prop_assert, prop_assert_eq, prop_oneof};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};

const SEED: u64 = 0x39108;

const CASES: u32 = 1024;

fn check<S: Strategy>(strategy: &S, test: impl Fn(S::Value) -> TestCaseResult) {
    let mut runner = TestRunner::new(Config {
        cases: CASES,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(error) = runner.run(strategy, test) {
        panic!("property failed with seed {SEED:#x}: {error}");
    }
}

/// Text weighted toward what Git treats specially.
fn text() -> impl Strategy<Value = String> {
    let special = select(vec![
        '-', '-', '=', ':', '^', '~', '@', '{', '}', '.', '/', ' ', '\n', '\0', '(', ')', '*',
    ]);
    vec(prop_oneof![special, proptest::char::any()], 0..16)
        .prop_map(|characters| characters.into_iter().collect())
}

/// Path bytes a child process can receive: anything but NUL.
fn path() -> impl Strategy<Value = OsString> {
    let byte = prop_oneof![select(&b"--:()/.*\n "[..]), 1_u8..=u8::MAX];
    vec(byte, 0..16).prop_map(OsString::from_vec)
}

fn arguments(call: &Call) -> Vec<OsString> {
    Git::sealed("/repository", None)
        .command(call)
        .get_args()
        .map(OsStr::to_os_string)
        .collect()
}

/// The arguments the runner puts before those of any call.
fn global_arguments() -> Vec<OsString> {
    let mut globals = arguments(&Call::new("status"));
    globals.pop();
    globals
}

#[test]
fn a_revision_is_refused_or_stays_an_operand() {
    let globals = global_arguments();
    check(&text(), |input| {
        let usable = !input.is_empty() && !input.starts_with('-') && !input.contains(['\0', '\n']);
        match Rev::new(&input) {
            Ok(rev) => {
                prop_assert!(usable);
                let built = arguments(&Call::new("rev-parse").flag("--verify").rev(&rev));
                let mut expected = globals.clone();
                expected.extend(["rev-parse".into(), "--verify".into(), (&input).into()]);
                prop_assert_eq!(built, expected);
            }
            Err(error) => {
                prop_assert!(!usable);
                let named = matches!(&error, Error::RevInvalid { rev, .. } if *rev == input);
                prop_assert!(named, "{error:?}");
            }
        }
        Ok(())
    });
}

#[test]
fn literal_paths_follow_the_end_of_options() {
    let globals = global_arguments();
    check(&vec(path(), 1..6), |paths| {
        let call = paths
            .iter()
            .fold(Call::new("ls-files"), |call, path| call.path(path));
        let mut expected = globals.clone();
        expected.extend(["--literal-pathspecs".into(), "ls-files".into(), "--".into()]);
        expected.extend(paths);
        prop_assert_eq!(arguments(&call), expected);
        Ok(())
    });
}

#[test]
fn literal_paths_beside_a_pathspec_carry_their_magic() {
    let globals = global_arguments();
    check(&path(), |input| {
        let call = Call::new("ls-files").pathspec(":(glob)*").path(&input);
        let mut literal = b":(literal)".to_vec();
        literal.extend_from_slice(input.as_bytes());
        let mut expected = globals.clone();
        expected.extend([
            "ls-files".into(),
            "--".into(),
            ":(glob)*".into(),
            OsString::from_vec(literal),
        ]);
        prop_assert_eq!(arguments(&call), expected);
        Ok(())
    });
}

#[test]
fn an_option_value_stays_with_its_option() {
    let globals = global_arguments();
    check(&path(), |value| {
        let call = Call::new("log").value("--grep", &value).value("-S", &value);
        let mut long = OsString::from("--grep=");
        long.push(&value);
        let mut expected = globals.clone();
        expected.extend(["log".into(), long, "-S".into(), value]);
        prop_assert_eq!(arguments(&call), expected);
        Ok(())
    });
}

#[test]
fn operands_go_after_the_marker_and_before_paths_as_given() {
    check(
        &(vec(path(), 1..4), vec(path(), 0..3)),
        |(operands, paths)| {
            let call = operands
                .iter()
                .fold(Call::new("fetch").flag("--quiet"), |call, value| {
                    call.operand(value)
                });
            let alone = arguments(&call);
            let mut expected = global_arguments();
            expected.extend(["fetch".into(), "--quiet".into(), "--".into()]);
            expected.extend(operands.iter().cloned());
            // Without a path the operands turn no pathspec mode on.
            prop_assert_eq!(&alone, &expected);

            let with_paths = arguments(&paths.iter().fold(call, |call, path| call.path(path)));
            let tail: Vec<_> = operands.iter().chain(&paths).cloned().collect();
            prop_assert!(with_paths.ends_with(&tail));
            prop_assert_eq!(
                with_paths.len(),
                expected.len() + paths.len() + usize::from(!paths.is_empty())
            );
            Ok(())
        },
    );
}
