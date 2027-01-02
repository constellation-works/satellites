//! The glob grammar, the rule list and rule expansion, through the public API.

#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "rule fixture: builds the directory trees, files and links a rule is expanded against"
)]

use cw_sandbox::Error;
#[cfg(unix)]
use cw_sandbox::rule::Target;
use cw_sandbox::rule::{Glob, List, expand, expand_each};
use std::collections::BTreeSet;
#[cfg(unix)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};

/// Whether this target matches paths without regard to case.
const CASE_INSENSITIVE: bool = cfg!(any(target_os = "macos", windows));

fn glob(rule: &str) -> Glob {
    Glob::new(rule).expect("the rule translates")
}

/// A canonical temporary root: on macOS the temporary directory is spelled
/// through a link.
fn root() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().canonicalize().expect("canonical root");
    (temp, path)
}

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    std::fs::write(path, b"x").expect("write file");
}

fn rule(root: &Path, tail: &str) -> String {
    // Windows canonical paths start with a verbatim prefix whose '?' is
    // a glob operator. Spell the rule as a normal drive or UNC path.
    #[cfg(windows)]
    let root = {
        let path = root.to_str().expect("temporary path").replace('\\', "/");
        match path.strip_prefix("//?/UNC/") {
            Some(share) => format!("//{share}"),
            None => path.strip_prefix("//?/").unwrap_or(&path).to_owned(),
        }
    };
    #[cfg(not(windows))]
    let root = root.display();
    format!("{root}/{tail}")
}

#[test]
fn each_operator_translates_to_its_pattern() {
    for (rule, pattern) in [
        (".", "^$"),
        ("/**", "^.*$"),
        ("**", "^.*$"),
        ("/a/**", "^/a(?:/.*)?$"),
        ("**/secrets/**", "^(?:.*/)?secrets(?:/.*)?$"),
        ("/a/**/b", "^/a/(?:.*/)?b$"),
        ("/a/*.rs", r"^/a/[^/]*\.rs$"),
        ("/a/?", "^/a/[^/]$"),
        ("/a/b+c", r"^/a/b\+c$"),
        ("/a/**b", "^/a/.*b$"),
    ] {
        assert_eq!(glob(rule).pattern(), pattern, "rule `{rule}`");
    }
}

#[test]
fn a_subtree_rule_matches_its_root_and_everything_beneath_it_only() {
    let subtree = glob("/work/data/**");
    assert!(subtree.matches(Path::new("/work/data")));
    assert!(subtree.matches(Path::new("/work/data/a/b.txt")));
    assert!(!subtree.matches(Path::new("/work/database")));
    assert!(!subtree.matches(Path::new("/work")));
}

/// A `*` or `?` in a subtree rule's prefix stays an operator. Escaping the
/// prefix whole would make `**/secrets/**` match nothing and void a deny.
#[test]
fn a_wildcard_in_a_subtree_prefix_is_still_a_wildcard() {
    let deny = glob("**/secrets/**");
    assert!(deny.matches(Path::new("/work/secrets")));
    assert!(deny.matches(Path::new("/work/deep/secrets/key")));
    assert!(deny.matches_text("secrets/key"));
    assert!(!deny.matches(Path::new("/work/secrets-old/key")));
}

#[test]
fn a_star_and_a_question_mark_stay_inside_one_segment() {
    let star = glob("/work/*.env");
    assert!(star.matches(Path::new("/work/prod.env")));
    assert!(!star.matches(Path::new("/work/nested/prod.env")));
    let one = glob("/work/file?");
    assert!(one.matches(Path::new("/work/file1")));
    assert!(!one.matches(Path::new("/work/file")));
    assert!(!one.matches(Path::new("/work/file/")));
}

/// A newline is not a separator: `**` crosses it, and so do `*` and `?`.
#[test]
fn a_newline_in_a_name_does_not_end_a_match() {
    assert!(glob("/work/**").matches_text("/work/a\nb/c"));
    assert!(glob("/work/*").matches_text("/work/a\nb"));
    assert!(glob("/work/a?b").matches_text("/work/a\nb"));
}

#[test]
fn a_leading_bang_is_not_part_of_the_glob() {
    assert_eq!(glob("!/work/**").pattern(), glob("/work/**").pattern());
}

#[test]
fn case_follows_the_target_filesystem() {
    assert_eq!(
        glob("/Work/File").matches(Path::new("/work/file")),
        CASE_INSENSITIVE
    );
}

#[test]
fn the_last_matching_rule_decides() {
    let rules = [
        "/work/**".to_owned(),
        "!/work/secrets/**".to_owned(),
        "/work/secrets/public/**".to_owned(),
        "!**/.env".to_owned(),
    ];
    let list = List::compile(&rules).expect("the rules translate");

    assert!(list.allows(Path::new("/work/src/main.rs")));
    assert!(!list.allows(Path::new("/work/secrets/key")));
    assert!(list.allows(Path::new("/work/secrets/public/readme")));
    assert!(!list.allows(Path::new("/work/secrets/public/.env")));
    assert!(!list.allows(Path::new("/elsewhere")), "no rule matches");

    assert_eq!(
        list.deciding_rule(Path::new("/work/secrets/key")),
        Some("!/work/secrets/**")
    );
    assert_eq!(list.deciding_rule(Path::new("/elsewhere")), None);
}

#[test]
fn a_later_allow_overrides_an_earlier_deny_whatever_their_width() {
    let rules = ["!/work/a/b/c".to_owned(), "/work/**".to_owned()];
    let list = List::compile(&rules).expect("the rules translate");
    assert!(list.allows(Path::new("/work/a/b/c")));
}

#[test]
fn an_exact_file_rule_matches_the_search_root_without_a_trailing_separator() {
    let (_temp, root) = root();
    let file = root.join("settings");
    touch(&file);
    let exact = rule(&root, "settings");

    assert_eq!(expand(&[exact]).expect("expand"), BTreeSet::from([file]));
}

#[test]
fn a_rule_expands_to_every_existing_match_beneath_its_prefix() {
    let (_temp, root) = root();
    touch(&root.join(".env"));
    touch(&root.join("app/.env"));
    touch(&root.join("app/deep/.env"));
    touch(&root.join("app/env.txt"));

    let matches = expand(&[rule(&root, "**/.env")]).expect("expand");

    assert_eq!(
        matches,
        BTreeSet::from([
            root.join(".env"),
            root.join("app/.env"),
            root.join("app/deep/.env"),
        ])
    );
}

#[test]
fn rules_that_share_a_root_are_each_keyed_by_their_own_spelling() {
    let (_temp, root) = root();
    touch(&root.join("a.key"));
    touch(&root.join("b.pem"));
    let keys = rule(&root, "*.key");
    let pems = rule(&root, "*.pem");
    let none = rule(&root, "*.none");

    let matches =
        expand_each([keys.as_str(), pems.as_str(), keys.as_str(), none.as_str()]).expect("expand");

    assert_eq!(matches.len(), 3, "a repeated rule is expanded once");
    let entries = |rule: &str| -> Vec<PathBuf> {
        matches[rule]
            .iter()
            .map(|found| found.entry.clone())
            .collect()
    };
    assert_eq!(entries(&keys), [root.join("a.key")]);
    assert_eq!(entries(&pems), [root.join("b.pem")]);
    assert!(entries(&none).is_empty());
}

#[cfg(unix)]
#[test]
fn a_matched_link_resolves_to_its_target() {
    let (_temp, root) = root();
    touch(&root.join("real/secret.txt"));
    std::fs::create_dir(root.join("links")).expect("links dir");
    std::os::unix::fs::symlink(root.join("real/secret.txt"), root.join("links/alias.txt"))
        .expect("symlink");
    let alias = rule(&root, "links/*.txt");

    let matches = expand_each([alias.as_str()]).expect("expand");
    let found = matches[alias.as_str()].iter().next().expect("one match");

    assert_eq!(found.entry, root.join("links/alias.txt"));
    assert_eq!(
        found.target,
        Target::Resolved(root.join("real/secret.txt")),
        "the grant or deny must land on the file the link reaches"
    );
    assert_eq!(
        expand(&[alias]).expect("expand"),
        BTreeSet::from([root.join("real/secret.txt")])
    );
}

/// A dangling link is a match with nothing behind it: it resolves to
/// nothing, and naming the entry itself keeps it covered.
#[cfg(unix)]
#[test]
fn a_matched_dangling_link_is_reported_as_dangling_and_kept_by_its_own_name() {
    let (_temp, root) = root();
    std::os::unix::fs::symlink("nowhere", root.join("ghost.env")).expect("symlink");
    let ghost = rule(&root, "*.env");

    let matches = expand_each([ghost.as_str()]).expect("expand");
    let found = matches[ghost.as_str()].iter().next().expect("one match");

    assert_eq!(found.target, Target::Dangling(PathBuf::from("nowhere")));
    assert_eq!(found.target.resolved(), None);
    assert_eq!(
        expand(&[ghost]).expect("expand"),
        BTreeSet::from([root.join("ghost.env")])
    );
}

/// A rule spelled through a link still finds what lies behind it: the walk
/// runs under the physical directory and the rule is matched under its own
/// spelling as well.
#[cfg(unix)]
#[test]
fn a_rule_spelled_through_a_linked_directory_matches_the_physical_files() {
    let (_temp, root) = root();
    touch(&root.join("real/notes.txt"));
    std::os::unix::fs::symlink(root.join("real"), root.join("alias")).expect("symlink");

    let matches = expand(&[rule(&root, "alias/*.txt")]).expect("expand");

    assert_eq!(matches, BTreeSet::from([root.join("real/notes.txt")]));
}

#[test]
fn a_rule_whose_prefix_does_not_exist_yet_expands_from_its_nearest_ancestor() {
    let (_temp, root) = root();
    let matches = expand(&[rule(&root, "not/yet/here/*.txt")]).expect("expand");
    assert!(matches.is_empty());
}

#[test]
fn a_relative_rule_with_no_existing_ancestor_is_refused() {
    let error = expand(&["no-such-directory-here/*.txt".to_owned()])
        .expect_err("nothing to resolve the rule under");
    assert!(matches!(error, Error::NoAncestor { .. }), "got {error:?}");
    assert_eq!(error.kind(), cw_base::Kind::Refused);
}

/// The mark says how a rule list uses a rule, not which paths it names.
#[test]
fn a_rule_with_a_leading_bang_expands_to_what_its_body_matches() {
    let (_temp, root) = root();
    touch(&root.join("keep/a.env"));
    touch(&root.join("keep/b.txt"));
    let plain = rule(&root, "keep/*.env");
    let marked = format!("!{plain}");

    let matches = expand_each([marked.as_str(), plain.as_str()]).expect("expand");

    assert_eq!(matches[marked.as_str()], matches[plain.as_str()]);
    let found: Vec<&Path> = matches[marked.as_str()]
        .iter()
        .map(|entry| entry.entry.as_path())
        .collect();
    assert_eq!(found, [root.join("keep/a.env")]);
    assert_eq!(
        expand(&[marked]).expect("expand the marked rule"),
        expand(&[plain]).expect("expand the plain rule")
    );
}

/// A backslash is a character of a file name on the hosts this crate
/// confines, never a separator: one name stays one segment.
#[cfg(unix)]
#[test]
fn a_backslash_in_a_name_is_part_of_the_name() {
    let name = Path::new("/d/a\\b.env");

    assert!(glob("/d/*.env").matches(name));
    assert!(glob("/d/a?b.env").matches(name));
    assert!(glob("/d/a\\b.env").matches(name));
    assert!(!glob("/d/a/b.env").matches(name));
    assert!(!glob("/d/*/b.env").matches(name));

    let rules = ["/d/**".to_owned(), "!/d/*.env".to_owned()];
    let list = List::compile(&rules).expect("compile");
    assert!(!list.allows(name));
    assert_eq!(list.deciding_rule(name), Some("!/d/*.env"));
}

/// Windows reads a backslash in a path as `/`. A rule is not rewritten, so
/// a backslash written in one names no separator.
#[cfg(windows)]
#[test]
fn a_backslash_in_a_path_is_a_separator() {
    let path = Path::new(r"\d\a\b.env");

    assert!(glob("/d/a/b.env").matches(path));
    assert!(glob("/d/*/b.env").matches(path));
    assert!(!glob("/d/*.env").matches(path));
    assert!(!glob("/d/a?b.env").matches(path));
    assert!(!glob(r"/d/a\b.env").matches(path));
}

#[cfg(unix)]
#[test]
fn a_rule_expands_to_a_file_whose_name_holds_a_backslash() {
    let (_temp, root) = root();
    touch(&root.join("a\\b.env"));
    touch(&root.join("plain.env"));
    touch(&root.join("a/b.env"));

    let found = expand(&[rule(&root, "*.env")]).expect("expand");

    assert_eq!(
        found,
        BTreeSet::from([root.join("a\\b.env"), root.join("plain.env")])
    );
}

/// A byte that is not UTF-8 text is one character no rule can spell. Every
/// wildcard covers it and no literal does, so a name that is not UTF-8 is
/// never taken for a name that is.
#[cfg(unix)]
#[test]
fn a_name_that_is_not_utf8_is_covered_by_a_wildcard_and_by_no_literal() {
    let bytes = Path::new("/d").join(OsStr::from_bytes(b"caf\xe9.env"));

    assert!(glob("/d/*.env").matches(&bytes));
    assert!(glob("/d/caf?.env").matches(&bytes));
    assert!(glob("/d/**").matches(&bytes));
    assert!(glob("**/*.env").matches(&bytes));
    assert!(!glob("/d/caf\u{e9}.env").matches(&bytes));
    assert!(!glob("/d/caf.env").matches(&bytes));
    assert!(!glob("/d/caf??.env").matches(&bytes));
    // A NUL in a rule matches nothing, so it cannot stand for such a byte.
    assert!(!glob("/d/caf\0.env").matches(&bytes));
    assert!(!glob("/d/caf\0.env").matches_text("/d/caf\0.env"));
}

/// U+FFFD is a character a file can really be named with. A rule that
/// holds it names that file and not the sibling whose name is not UTF-8.
#[cfg(unix)]
#[test]
fn the_replacement_character_in_a_rule_does_not_match_a_name_that_is_not_utf8() {
    let bytes = Path::new("/d").join(OsStr::from_bytes(b"caf\xe9.env"));
    let named = Path::new("/d/caf\u{fffd}.env");

    let exact = glob("/d/caf\u{fffd}.env");
    assert!(exact.matches(named));
    assert!(!exact.matches(&bytes));
    let suffix = glob("/d/*\u{fffd}.env");
    assert!(suffix.matches(named));
    assert!(!suffix.matches(&bytes));

    // The ordered exception: every `.env` denied, one real name allowed.
    let rules = [
        "/d/**".to_owned(),
        "!/d/*.env".to_owned(),
        "/d/caf\u{fffd}.env".to_owned(),
    ];
    let list = List::compile(&rules).expect("compile");
    assert!(list.allows(named));
    assert!(!list.allows(&bytes));
    assert_eq!(list.deciding_rule(&bytes), Some("!/d/*.env"));
}

/// `?` is one character, however many bytes encode it, and one byte that
/// is not UTF-8 text.
#[test]
fn a_question_mark_is_one_character_or_one_byte_that_is_not_text() {
    let one = glob("/d/caf?.env");
    let two = glob("/d/caf??.env");

    for name in [
        "/d/caf\u{e9}.env",
        "/d/caf\u{20ac}.env",
        "/d/caf\u{1f600}.env",
    ] {
        assert!(one.matches(Path::new(name)), "{name}");
        assert!(!two.matches(Path::new(name)), "{name}");
    }
    // Two stray bytes, and a three-byte character cut short after two.
    #[cfg(unix)]
    for name in [&b"caf\xe9\xe9.env"[..], &b"caf\xe2\x82.env"[..]] {
        let path = Path::new("/d").join(OsStr::from_bytes(name));
        assert!(!one.matches(&path), "{path:?}");
        assert!(two.matches(&path), "{path:?}");
    }
}

/// The path an expansion returns keeps its bytes: only the match reads it
/// as text. macOS refuses to create such a name, so this runs on Linux.
#[cfg(target_os = "linux")]
#[test]
fn a_rule_expands_to_a_name_that_is_not_utf8_and_tells_it_from_its_sibling() {
    let (_temp, root) = root();
    let bytes = root.join(OsStr::from_bytes(b"caf\xe9.env"));
    let named = root.join("caf\u{fffd}.env");
    touch(&bytes);
    touch(&named);

    let every = expand(&[rule(&root, "*.env")]).expect("expand");
    let exact = expand(&[rule(&root, "caf\u{fffd}.env")]).expect("expand");
    let suffix = expand(&[rule(&root, "*\u{fffd}.env")]).expect("expand");

    assert_eq!(every, BTreeSet::from([bytes, named.clone()]));
    assert_eq!(exact, BTreeSet::from([named.clone()]));
    assert_eq!(suffix, BTreeSet::from([named]));
}

#[cfg(unix)]
#[test]
fn an_exact_rule_through_a_link_finds_its_file() {
    let (_temp, root) = root();
    touch(&root.join("real/settings"));
    std::os::unix::fs::symlink(root.join("real/settings"), root.join("alias")).expect("symlink");
    let alias = rule(&root, "alias");

    let matches = expand(std::slice::from_ref(&alias)).expect("expand");

    assert_eq!(matches, BTreeSet::from([root.join("real/settings")]));
}

#[test]
fn expansion_requires_absolute_rules_even_with_an_existing_prefix() {
    for rule in [
        "*.txt",
        "**/.env",
        "!*.txt",
        "./*.txt",
        "src/*.rs",
        "Cargo.toml",
    ] {
        assert!(
            matches!(expand(&[rule.to_owned()]), Err(Error::NoAncestor { .. })),
            "{rule}"
        );
        assert!(
            matches!(expand_each([rule]), Err(Error::NoAncestor { .. })),
            "{rule}"
        );
    }
}
