//! Properties of the crate's parsers and escapers, through the public API.
//!
//! Every run draws the same cases from a fixed seed. To search further,
//! change the seed or the case counts and run again.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "mount table fixture: builds the directories and links a table names"
)]

use cw_sandbox::bwrap::Mounts;
use cw_sandbox::rule::Glob;
use cw_sandbox::seatbelt::{Network, Profile, escape, regex_escape};
use proptest::collection::vec;
use proptest::prelude::{ProptestConfig, Strategy, any, prop_oneof};
use proptest::sample::select;
use proptest::test_runner::{FileFailurePersistence, RngSeed};
use proptest::{prop_assert, prop_assert_eq, proptest};
use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

/// Whether this target matches paths without regard to case.
const CASE_INSENSITIVE: bool = cfg!(target_os = "macos");

/// The operators of an SBPL regex, which `regex_escape` must neutralise.
const OPERATORS: &str = ".+*?()|^${}[]\\";

/// One step of the reference reading of a glob.
#[derive(Debug, Clone, Copy)]
enum Token {
    /// `**/`: any number of leading directories.
    Directories,
    /// `**`: anything.
    Anything,
    /// `*`: anything inside one segment.
    InSegment,
    /// `?`: one character that is not `/`.
    One,
    Literal(char),
}

fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        rng_seed: RngSeed::Fixed(0x39104),
        failure_persistence: Some(Box::new(FileFailurePersistence::Direct(
            "tests/property.regressions",
        ))),
        ..ProptestConfig::default()
    }
}

/// Text drawn from `alphabet`.
fn text_of(
    alphabet: &'static [char],
    length: std::ops::Range<usize>,
) -> impl Strategy<Value = String> {
    vec(select(alphabet), length).prop_map(|characters| characters.into_iter().collect())
}

/// Any characters at all.
fn any_text(length: usize) -> impl Strategy<Value = String> {
    vec(any::<char>(), 0..length).prop_map(|characters| characters.into_iter().collect())
}

fn tokens(rule: &str) -> Vec<Token> {
    let mut rest = rule;
    let mut found = Vec::new();
    while let Some(first) = rest.chars().next() {
        let (token, length) = if rest.starts_with("**/") {
            (Token::Directories, 3)
        } else if rest.starts_with("**") {
            (Token::Anything, 2)
        } else if first == '*' {
            (Token::InSegment, 1)
        } else if first == '?' {
            (Token::One, 1)
        } else {
            (Token::Literal(first), first.len_utf8())
        };
        found.push(token);
        rest = &rest[length..];
    }
    found
}

fn same(left: char, right: char) -> bool {
    left == right || (CASE_INSENSITIVE && left.eq_ignore_ascii_case(&right))
}

/// Whether `tokens` cover all of `path`: the set of positions reached after
/// each token.
fn covers(tokens: &[Token], path: &[char]) -> bool {
    let mut reached = vec![false; path.len() + 1];
    reached[0] = true;
    for token in tokens {
        let mut next = vec![false; path.len() + 1];
        for start in (0..=path.len()).filter(|start| reached[*start]) {
            match *token {
                Token::Literal(literal) => {
                    if path.get(start).is_some_and(|found| same(*found, literal)) {
                        next[start + 1] = true;
                    }
                }
                Token::One => {
                    if path.get(start).is_some_and(|found| *found != '/') {
                        next[start + 1] = true;
                    }
                }
                Token::InSegment => {
                    let stop = path[start..]
                        .iter()
                        .position(|found| *found == '/')
                        .map_or(path.len(), |offset| start + offset);
                    next[start..=stop].fill(true);
                }
                Token::Anything => next[start..].fill(true),
                Token::Directories => {
                    next[start] = true;
                    for end in start..path.len() {
                        if path[end] == '/' {
                            next[end + 1] = true;
                        }
                    }
                }
            }
        }
        reached = next;
    }
    reached[path.len()]
}

/// The grammar as `rule::glob` documents it, written the obvious way.
fn reference(rule: &str, path: &str) -> bool {
    let path: Vec<char> = path.chars().collect();
    if rule == "." {
        return path.is_empty();
    }
    let Some(prefix) = rule.strip_suffix("/**") else {
        return covers(&tokens(rule), &path);
    };
    if prefix.is_empty() {
        return true;
    }
    let prefix = tokens(prefix);
    covers(&prefix, &path)
        || (0..path.len()).any(|end| path[end] == '/' && covers(&prefix, &path[..end]))
}

/// A rule and a path built by filling its wildcards, so that matches are
/// drawn as often as misses.
fn rule_and_near_path() -> impl Strategy<Value = (String, String)> {
    const PIECES: &[&str] = &[
        "a", "B", "/", "/", "**/", "**", "*", "?", "/**", ".", "\\", "(", "[", "+", "\n", "€",
    ];
    const FILLS: &[&str] = &["", "a", "b", "A/", "/", "x/y", "€", "\n", "."];
    vec((select(PIECES), select(FILLS)), 0..9).prop_map(|parts| {
        let mut rule = String::new();
        let mut path = String::new();
        for (piece, fill) in parts {
            rule.push_str(piece);
            if piece.contains(['*', '?']) {
                path.push_str(fill);
            } else {
                path.push_str(piece);
            }
        }
        (rule, path)
    })
}

/// One name a directory can have, with the characters a mount table escapes.
fn name() -> impl Strategy<Value = OsString> {
    let mut pieces: Vec<&'static [u8]> = vec![
        b"a",
        b"b",
        b" ",
        b"\t",
        b"\n",
        b"\\",
        b"\"",
        "é".as_bytes(),
        b"040",
    ];
    // macOS refuses to create a name that is not UTF-8.
    if cfg!(target_os = "linux") {
        pieces.push(b"\xff");
    }
    vec(select(pieces), 1..6).prop_map(|parts| OsString::from_vec(parts.concat()))
}

/// `path` as a mount table writes it.
fn field(path: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b' ' | b'\t' | b'\n' | b'\\' => out.extend(format!("\\{byte:03o}").into_bytes()),
            _ => out.push(byte),
        }
    }
    out
}

fn line(device: &str, root: &Path, point: &Path) -> Vec<u8> {
    let mut out = format!("31 30 {device} ").into_bytes();
    out.extend(field(root));
    out.push(b' ');
    out.extend(field(point));
    out.extend_from_slice(b" rw - ext4 /dev/x rw\n");
    out
}

/// Lines of fewer than five fields, which are not mounts.
fn short_line() -> impl Strategy<Value = String> {
    vec(select(vec!["31", "30", "8:1", "/", "x\\040y"]), 0..5).prop_map(|fields| fields.join(" "))
}

/// A table of arbitrary bytes, weighted towards what a table is made of.
fn table_bytes() -> impl Strategy<Value = Vec<u8>> {
    prop_oneof![
        vec(any::<u8>(), 0..200),
        vec(select(b" \n\\/:0123456789ab\xff".to_vec()), 0..200),
    ]
}

/// What an SBPL string literal holding `text` reads as, or `None` when the
/// text would end the literal or a backslash escapes something `escape`
/// does not.
fn read_literal(text: &str) -> Option<String> {
    let mut characters = text.chars();
    let mut out = String::new();
    while let Some(character) = characters.next() {
        match character {
            '\\' => out.push(
                characters
                    .next()
                    .filter(|next| matches!(next, '"' | '\\'))?,
            ),
            '"' => return None,
            _ => out.push(character),
        }
    }
    Some(out)
}

/// What a regex holding `text` matches literally, or `None` when any of it
/// is an operator or a backslash gives an ordinary character a meaning.
fn read_regex(text: &str) -> Option<String> {
    let mut characters = text.chars();
    let mut out = String::new();
    while let Some(character) = characters.next() {
        if character == '\\' {
            out.push(characters.next().filter(|next| OPERATORS.contains(*next))?);
        } else if OPERATORS.contains(character) {
            return None;
        } else {
            out.push(character);
        }
    }
    Some(out)
}

proptest! {
    #![proptest_config(config(2048))]

    #[test]
    fn a_glob_agrees_with_the_reference_on_paths_near_its_rule(
        (rule, near) in rule_and_near_path(),
        other in text_of(&['a', 'b', 'A', '/', '.', '\\', '(', '+', '\n', '€'], 0..8),
    ) {
        let glob = Glob::new(&rule).expect("a short rule compiles");
        for path in [&near, &other] {
            let expected = reference(&rule, path);
            let found = (glob.matches_text(path), glob.matches(Path::new(path)));
            prop_assert_eq!(found, (expected, expected), "rule {:?}, path {:?}", rule, path);
        }
    }

    #[test]
    fn a_rule_without_a_wildcard_matches_exactly_itself(
        rule in text_of(&['a', 'b', '/', '.', '\\', '(', ')', '[', '+', '$', '€'], 0..12),
        other in text_of(&['a', 'b', '/', '.', '\\', '(', ')', '[', '+', '$', '€'], 0..12),
    ) {
        // `.` is the one rule that stands for another text, the empty path.
        if rule != "." {
            let glob = Glob::new(&rule).expect("a short rule compiles");
            prop_assert!(glob.matches_text(&rule));
            prop_assert_eq!(glob.matches_text(&other), other == rule);
        }
    }

    #[test]
    fn a_subtree_rule_matches_its_path_and_what_is_beneath_only(
        prefix in text_of(&['a', 'b', '/', '.', '(', '+', '€'], 1..10),
        tail in text_of(&['a', 'b', '.', '-', ' '], 1..6),
        below in text_of(&['a', 'b', '/', '.', '\n'], 0..6),
    ) {
        let glob = Glob::new(&format!("{prefix}/**")).expect("a short rule compiles");
        prop_assert!(glob.matches_text(&prefix));
        let beneath = format!("{prefix}/{below}");
        prop_assert!(glob.matches_text(&beneath), "{:?}", beneath);
        // `tail` holds no `/`, so this only shares the text.
        let sibling = format!("{prefix}{tail}");
        prop_assert!(!glob.matches_text(&sibling), "{:?}", sibling);
    }

    #[test]
    fn a_leading_bang_is_not_part_of_a_glob((rule, near) in rule_and_near_path()) {
        // One `!` is dropped, so a rule that starts with its own is not this
        // property's.
        if !rule.starts_with('!') {
            let plain = Glob::new(&rule).expect("a short rule compiles");
            let marked = Glob::new(&format!("!{rule}")).expect("a short rule compiles");
            prop_assert_eq!(marked.pattern(), plain.pattern());
            prop_assert_eq!(marked.matches_text(&near), plain.matches_text(&near));
        }
    }

    #[test]
    fn a_byte_that_is_not_text_is_matched_by_a_wildcard_only(
        before in text_of(&['a', 'b', '.', '-', 'é'], 0..4),
        after in text_of(&['a', 'b', '.', '-', 'é'], 0..4),
        byte in 0x80_u8..,
    ) {
        // ASCII on each side of the byte, so it joins no neighbour into text.
        let mut name = format!("/d/{before}x").into_bytes();
        name.push(byte);
        name.extend(format!("x{after}").into_bytes());
        let path = PathBuf::from(OsString::from_vec(name));
        let matches =
            |rule: &str| Glob::new(rule).expect("a short rule compiles").matches(&path);
        let one_character = format!("/d/{before}x?x{after}");
        let replacement = format!("/d/{before}x\u{fffd}x{after}");
        let nothing_there = format!("/d/{before}xx{after}");

        prop_assert!(matches(&one_character));
        prop_assert!(matches("/d/*"));
        prop_assert!(matches("/d/**"));
        prop_assert!(!matches(&replacement));
        prop_assert!(!matches(&nothing_there));
    }

    #[test]
    fn an_escaped_string_reads_back_as_itself(value in any_text(40)) {
        prop_assert_eq!(read_literal(&escape(&value)), Some(value));
    }

    #[test]
    fn a_name_escaped_for_a_regex_reads_back_as_itself(value in any_text(40)) {
        prop_assert_eq!(read_regex(&regex_escape(&value)), Some(value.clone()));
        let written = escape(&regex_escape(&value));
        let read = read_literal(&written).and_then(|regex| read_regex(&regex));
        prop_assert_eq!(read, Some(value));
    }

    #[test]
    fn a_mount_table_of_any_bytes_is_read(bytes in table_bytes()) {
        let mounts = Mounts::parse(&bytes);
        let _ = mounts.alias(Path::new("/"));
        let _ = mounts.alias(Path::new("/cw-property-absent/x"));
    }

    #[test]
    fn a_line_of_fewer_than_five_fields_is_not_a_mount(
        before in vec(short_line(), 0..5),
        after in vec(short_line(), 0..5),
    ) {
        let mount = "30 1 8:1 / /here rw - ext4 /dev/x rw".to_owned();
        let table: Vec<String> = before.into_iter().chain([mount.clone()]).chain(after).collect();
        prop_assert_eq!(
            Mounts::parse(table.join("\n").as_bytes()),
            Mounts::parse(mount.as_bytes())
        );
    }
}

proptest! {
    #![proptest_config(config(256))]

    // Fewer cases: each arbitrary rule compiles its own Unicode automaton.
    #[test]
    fn a_glob_never_panics(rule in any_text(16), path in any_text(40)) {
        if let Ok(glob) = Glob::new(&rule) {
            let _ = glob.matches_text(&path);
            let _ = glob.matches(Path::new(&path));
        }
    }

    #[test]
    fn a_table_of_any_names_answers_for_the_original_paths(
        source in name(),
        view in name(),
        below in vec(name(), 1..3),
        other_filesystem in proptest::bool::ANY,
    ) {
        let temp = tempfile::tempdir().expect("temporary root");
        let base = temp.path().canonicalize().expect("resolve the root");
        // The prefixes keep the two names apart.
        let prefixed = |prefix: &str, name: &OsString| {
            let mut full = OsString::from(prefix);
            full.push(name);
            full
        };
        let (source, view) = (prefixed("s", &source), prefixed("v", &view));
        let below: PathBuf = below.iter().collect();
        let target = base.join(&source).join(&below);
        std::fs::create_dir_all(&target).expect("the directories");
        // A link stands in for the second mount.
        symlink(base.join(&source), base.join(&view)).expect("the second mount");

        let mut table = line("8:1", Path::new("/"), &base);
        let device = if other_filesystem { "8:2" } else { "8:1" };
        table.extend(line(device, &Path::new("/").join(&source), &base.join(&view)));

        let expected = (!other_filesystem).then(|| base.join(&view).join(&below));
        prop_assert_eq!(Mounts::parse(&table).alias(&target).expect("inspect"), expected);
    }

    #[test]
    fn every_outbound_deny_is_repeated_whole_after_the_loopback_allow(
        names in vec(
            text_of(&['a', ' ', '"', '\'', '(', ')', '\\', '\n', ';', 'é'], 1..12),
            1..4,
        ),
        comment in text_of(&['a', ' ', ';', '(', ')', '"', '#', '\\'], 0..12),
    ) {
        let paths: Vec<PathBuf> = names
            .iter()
            .map(|name| Path::new("/cw-property-absent").join(name))
            .collect();
        let mut profile = Profile::deny_default();
        profile.mask_subpaths(&paths).expect("absolute UTF-8 paths");
        // A caller's comment opens and closes nothing.
        profile.raw(&format!("; {comment}\n"));
        profile.network(Network::Loopback);

        let denies: String = paths
            .iter()
            .map(|path| {
                let path = escape(path.to_str().expect("UTF-8"));
                format!("(deny network-outbound (remote unix-socket (subpath \"{path}\")))\n")
            })
            .collect();
        let repeated = format!("(allow network* (remote unix-socket))\n{denies}");
        prop_assert!(profile.text().ends_with(&repeated), "{}", profile.text());
    }
}

/// The reference itself, on cases whose answer the grammar states.
#[test]
fn the_reference_reads_the_documented_grammar() {
    for (rule, path, expected) in [
        ("**/x", "x", true),
        ("**/x", "a/b/x", true),
        ("/a/*", "/a/b/c", false),
        ("/a/**", "/a", true),
        ("/a/**", "/ab", false),
        ("/a/?", "/a/b", true),
        (".", "", true),
    ] {
        assert_eq!(reference(rule, path), expected, "{rule} on {path}");
    }
}
