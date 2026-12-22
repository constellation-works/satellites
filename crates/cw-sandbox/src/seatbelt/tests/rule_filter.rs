//! A rule's Seatbelt filter and [`Glob`] are two readings of one rule, and
//! they match the same paths. Both are read here as text: nothing is
//! launched.
//!
//! macOS only, where both fold letter case. A `(regex ...)` filter spells
//! the case of ASCII letters in its pattern, so its paths change case. A
//! `(subpath ...)` filter spells no case, so its paths keep the rule's.

use proptest::collection::vec;
use proptest::prelude::{ProptestConfig, Strategy, prop_oneof};
use proptest::sample::select;
use proptest::test_runner::RngSeed;
use proptest::{prop_assert_eq, proptest};
use regex::RegexBuilder;
use std::path::Path;

use crate::rule::{Glob, WriteScope};
use crate::seatbelt::filter::{allow_filter, deny_filter};

/// A directory that does not exist, so every rule under it is its own
/// physical path.
const ROOT: &str = "/cw-prop-nowhere";

/// Characters of a name, with ones a pattern or a string literal reads.
const NAMES: &[char] = &['a', 'B', '.', '+', '[', '(', '$', '\\', '"', ' ', 'é', '\n'];

/// Which paths a filter matches, read from its text.
fn filter_matches(filter: &str, path: &str) -> bool {
    let body = |kind: &str| {
        let quoted = filter.strip_prefix(kind)?.strip_suffix("\")")?;
        Some(quoted.replace("\\\"", "\"").replace("\\\\", "\\"))
    };
    if let Some(root) = body("(subpath \"") {
        return path
            .strip_prefix(&root)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    }
    let pattern = body("(regex \"").expect("a subpath or a regex");
    // Seatbelt's `.` matches a newline.
    RegexBuilder::new(&pattern)
        .dot_matches_new_line(true)
        .build()
        .expect("the emitted pattern")
        .is_match(path)
}

/// One part of a rule's component.
fn piece() -> impl Strategy<Value = String> {
    prop_oneof![
        4 => select(NAMES).prop_map(String::from),
        1 => select(&["*", "?", "**"][..]).prop_map(String::from),
    ]
}

/// What one wildcard or character of a rule stands for in a path near it.
fn filling() -> impl Strategy<Value = String> {
    vec(select(&['a', 'b', '.', '\n', '/', 'é'][..]), 0..4)
        .prop_map(|characters| characters.into_iter().collect())
}

/// `text` as a physical path under [`ROOT`]: no empty, `.` or `..` name.
fn physical_path(text: &str) -> String {
    let below = text.strip_prefix(ROOT).unwrap_or(text);
    let mut path = String::from(ROOT);
    for name in below.split('/') {
        if !matches!(name, "" | "." | "..") {
            path.push('/');
            path.push_str(name);
        }
    }
    path
}

/// A rule, and a path that follows it except where `fillings` leads away.
fn rule_and_path() -> impl Strategy<Value = (String, String)> {
    let component = prop_oneof![
        5 => vec(piece(), 1..4).prop_map(|pieces| pieces.concat()),
        1 => select(&["**"][..]).prop_map(String::from),
    ];
    let rule = (vec(component, 1..4), proptest::bool::ANY).prop_filter_map(
        "a physical rule",
        |(components, subtree)| {
            if components.iter().any(|name| name == "." || name == "..") {
                return None;
            }
            let suffix = if subtree { "/**" } else { "" };
            Some(format!("{ROOT}/{}{suffix}", components.join("/")))
        },
    );
    (rule, vec(filling(), 12), 0..4_u8).prop_map(|(rule, fillings, change)| {
        let mut fillings = fillings.into_iter().cycle();
        let mut next = move || fillings.next().unwrap_or_default();
        let mut text = String::new();
        let mut rest = rule.as_str();
        while let Some(first) = rest.chars().next() {
            let used = if rest.starts_with("**") {
                text.push_str(&next());
                2
            } else if first == '*' {
                text.push_str(&next().replace('/', ""));
                1
            } else if first == '?' {
                text.push(next().chars().next().unwrap_or('a'));
                1
            } else {
                text.push(first);
                first.len_utf8()
            };
            rest = &rest[used..];
        }
        match change {
            1 => text.push_str(&format!("/{}", next())),
            2 => {
                text.pop();
            }
            3 => text.truncate(text.rfind('/').unwrap_or(0)),
            _ => {}
        }
        (rule, physical_path(&text))
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4096,
        rng_seed: RngSeed::Fixed(0x39104),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_rules_filters_match_what_its_glob_matches((rule, near) in rule_and_path()) {
        let listed = [rule.clone()];
        let scope = WriteScope { root: Path::new(ROOT), rules: &listed };
        let filters = [
            deny_filter(&rule).expect("a deny filter"),
            allow_filter(&rule, None).expect("an allow filter"),
            allow_filter(&rule, Some(&scope)).expect("a listed allow filter"),
        ];
        for filter in &filters {
            // A rule with no wildcard names a directory to Seatbelt, and
            // all beneath it.
            let subpath = filter.starts_with("(subpath ");
            let read_as = if subpath && !rule.ends_with("/**") {
                format!("{rule}/**")
            } else {
                rule.clone()
            };
            let glob = Glob::new(&read_as).expect("a glob");
            let paths = if subpath {
                vec![near.clone(), ROOT.to_owned()]
            } else {
                let swapped = near.chars().map(|character| {
                    if character.is_ascii_lowercase() {
                        character.to_ascii_uppercase()
                    } else {
                        character.to_ascii_lowercase()
                    }
                });
                vec![near.clone(), swapped.collect(), ROOT.to_owned()]
            };
            for path in paths {
                prop_assert_eq!(
                    filter_matches(filter, &path),
                    glob.matches_text(&path),
                    "{:?} on {:?} as {:?}",
                    rule,
                    path,
                    filter
                );
            }
        }
    }
}
