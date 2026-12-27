//! Properties of the captured environment with arbitrary names and values.
//!
//! Every run draws the same cases from a fixed seed.

#![cfg(unix)]

use cw_app::{Env, Error};
use proptest::collection::{btree_map, vec};
use proptest::sample::select;
use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseResult, TestRunner};
use proptest::{prop_assert, prop_assert_eq, prop_oneof};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::path::PathBuf;

const SEED: u64 = 0x39110;

const CASES: u32 = 1024;

/// Text every generated value starts with, and no name can hold.
const MARKER: &str = "~value~";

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

/// The names the crate reads, or any bytes but `~`, which only values hold.
fn name() -> impl Strategy<Value = OsString> {
    let read = select(vec![
        "HOME",
        "USER",
        "USERNAME",
        "TERM",
        "NO_COLOR",
        "TALLY_ROOT",
        "TALLY_FORMAT",
        "TALLY_LOG",
    ])
    .prop_map(OsString::from);
    let any = vec(0_u8..b'~', 0..12).prop_map(OsString::from_vec);
    prop_oneof![read, any]
}

/// Empty, or the marker followed by any bytes, UTF-8 or not.
fn value() -> impl Strategy<Value = OsString> {
    let marked = vec(proptest::num::u8::ANY, 0..16).prop_map(|bytes| {
        let mut value = MARKER.as_bytes().to_vec();
        value.extend(bytes);
        OsString::from_vec(value)
    });
    prop_oneof![1 => proptest::strategy::Just(OsString::new()), 6 => marked]
}

fn variables() -> impl Strategy<Value = BTreeMap<OsString, OsString>> {
    btree_map(name(), value(), 0..12)
}

#[test]
fn every_reading_answers_from_the_captured_bytes() {
    check(&variables(), |variables| {
        let env = Env::from_vars(variables.clone());
        let set = |name: &str| {
            variables
                .get(OsStr::new(name))
                .map(OsString::as_os_str)
                .filter(|value| !value.is_empty())
        };
        for name in variables.keys().filter_map(|name| name.to_str()) {
            prop_assert_eq!(env.var(name), set(name));
        }
        prop_assert_eq!(env.home().map(|home| home.as_os_str()), set("HOME"));
        prop_assert_eq!(env.term(), set("TERM"));
        prop_assert_eq!(env.no_color(), set("NO_COLOR").is_some());
        let user = set("USER")
            .and_then(OsStr::to_str)
            .or_else(|| set("USERNAME").and_then(OsStr::to_str));
        prop_assert_eq!(env.user(), user);

        let app = env.app("tally");
        prop_assert_eq!(app.root(), set("TALLY_ROOT"));
        prop_assert_eq!(app.format(), set("TALLY_FORMAT"));
        prop_assert_eq!(app.log(), set("TALLY_LOG"));
        let expected = set("TALLY_ROOT").map(PathBuf::from).or_else(|| {
            set("HOME").map(|home| {
                let mut path = home.as_bytes().to_vec();
                if !path.ends_with(b"/") {
                    path.push(b'/');
                }
                path.extend_from_slice(b".tally");
                PathBuf::from(OsString::from_vec(path))
            })
        });
        match app.data_dir(None) {
            Ok(root) => prop_assert_eq!(Some(root), expected),
            Err(error) => {
                prop_assert!(expected.is_none());
                let named =
                    matches!(&error, Error::NoDataDir { root_var, .. } if root_var == "TALLY_ROOT");
                prop_assert!(named, "{error:?}");
            }
        }
        Ok(())
    });
}

#[test]
fn no_value_appears_in_debug_or_error_text() {
    check(&variables(), |variables| {
        let env = Env::from_vars(variables);
        let app = env.app("tally");
        let mut shown = vec![format!("{env:?}"), format!("{env:#?}"), format!("{app:?}")];
        if let Err(error) = app.data_dir(None) {
            shown.extend([format!("{error}"), format!("{error:?}")]);
        }
        for text in shown {
            prop_assert!(!text.contains(MARKER), "{text}");
        }
        Ok(())
    });
}
