//! The Seatbelt profile as text: what each clause writes, in what order,
//! and what is refused. These run on every Unix; the children that run
//! under a profile are in `seatbelt_enforce.rs`.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "profile fixture: builds the trees the rules name, links and unreadable \
              directories included"
)]

use cw_sandbox::Error;
use cw_sandbox::rule::WriteScope;
use cw_sandbox::seatbelt::{
    Network, Probe, Profile, ReadBoundary, deny_rule_reaches, escape, literal, probe, regex_escape,
    subpath,
};
use std::fs;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

/// A temporary root, as the filesystem resolves it.
fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temporary root");
    let physical = dir.path().canonicalize().expect("resolve the root");
    (dir, physical)
}

fn rules(rules: &[&str]) -> Vec<String> {
    rules.iter().map(|rule| (*rule).to_owned()).collect()
}

fn text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 fixture path")
}

#[test]
fn the_deny_default_start_is_this_text() {
    assert_eq!(
        Profile::deny_default().text(),
        "(version 1)\n\
         (deny default)\n\
         (allow file-read-metadata)\n\
         (allow file-read-data (literal \"/\"))\n\
         (allow process-fork)\n\
         (allow process-info* (target same-sandbox))\n\
         (allow signal (target same-sandbox))\n\
         (allow sysctl-read)\n\
         (allow system-mac-syscall (mac-policy-name \"vnguard\"))\n\
         (allow system-mac-syscall (require-all (mac-policy-name \"Sandbox\") \
         (mac-syscall-number 67)))\n\
         (allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))\n"
    );
    assert_eq!(Profile::empty().text(), "");
}

/// Paths that exist nowhere resolve to themselves, so this text is the
/// same on every host.
#[test]
fn clauses_are_written_in_the_order_they_are_called() {
    let read = rules(&["/cw-golden/ws/**", "!/cw-golden/home/.ssh/**"]);
    let modify = rules(&[
        "/cw-golden/ws/**",
        "!/cw-golden/ws/.git/**",
        "/cw-golden/ws/.git/objects",
        "!/cw-golden/ws/**/.env",
    ]);
    let mut profile = Profile::empty();
    profile.raw("(version 1)\n(allow default)\n");
    profile.write_rules(&modify, None).expect("write rules");
    let unlisted = profile
        .pin_denied_ancestors(&read, &modify, &[])
        .expect("pins");
    profile.raw("(allow file-read* (subpath \"/cw-golden/home/.ssh\"))\n");
    profile.read_denies(&read).expect("read denies");

    assert_eq!(unlisted, Vec::<PathBuf>::new());
    assert_eq!(
        profile.text(),
        "(version 1)\n\
         (allow default)\n\
         (allow file-write* (subpath \"/cw-golden/ws\"))\n\
         (deny file-write* (subpath \"/cw-golden/ws/.git\"))\n\
         (allow file-write* (subpath \"/cw-golden/ws/.git/objects\"))\n\
         (deny file-write* (regex \"^/[Cc][Ww]-[Gg][Oo][Ll][Dd][Ee][Nn]/[Ww][Ss]/(.*/)?\\\\.[Ee][Nn][Vv]$\"))\n\
         (allow file-read* (subpath \"/cw-golden/home/.ssh\"))\n\
         (deny file-read* file-read-metadata (subpath \"/cw-golden/home/.ssh\"))\n\
         (deny file-write-unlink (subpath \"/cw-golden/home/.ssh\"))\n"
    );
}

#[test]
fn a_glob_becomes_a_regex_that_ignores_case_and_a_trailing_subtree_a_subpath() {
    let cases = [
        ("/cw-golden/a", "(subpath \"/cw-golden/a\")"),
        ("/cw-golden/a/", "(subpath \"/cw-golden/a\")"),
        ("/cw-golden/a/**", "(subpath \"/cw-golden/a\")"),
        ("/", "(subpath \"/\")"),
        ("/**", "(subpath \"/\")"),
        ("/cw-1/*.md", "(regex \"^/[Cc][Ww]-1/[^/]*\\\\.[Mm][Dd]$\")"),
        ("/cw-1/?", "(regex \"^/[Cc][Ww]-1/[^/]$\")"),
        ("/cw-1/**/x", "(regex \"^/[Cc][Ww]-1/(.*/)?[Xx]$\")"),
        ("/cw-1/x**", "(regex \"^/[Cc][Ww]-1/[Xx].*$\")"),
        ("/cw-1/**/*", "(regex \"^/[Cc][Ww]-1/(.*/)?[^/]*$\")"),
        // A trailing `/**` covers the path before it, wildcards or not.
        (
            "/cw-1/**/.x/**",
            "(regex \"^/[Cc][Ww]-1/(.*/)?\\\\.[Xx](/.*)?$\")",
        ),
        ("/cw-1/*/x/**", "(regex \"^/[Cc][Ww]-1/[^/]*/[Xx](/.*)?$\")"),
        ("/cw-1/x*/**", "(regex \"^/[Cc][Ww]-1/[Xx][^/]*(/.*)?$\")"),
        ("/cw-1/x*/**/", "(regex \"^/[Cc][Ww]-1/[Xx][^/]*(/.*)?$\")"),
        ("/cw-1/x*/", "(regex \"^/[Cc][Ww]-1/[Xx][^/]*$\")"),
        (
            "/cw-1/*/(a+b)|^$\\{}[]",
            "(regex \"^/[Cc][Ww]-1/[^/]*/\\\\([Aa]\\\\+[Bb]\\\\)\\\\|\\\\^\\\\$\\\\\\\\\\\\{\\\\}\\\\[\\\\]$\")",
        ),
    ];
    for (rule, filter) in cases {
        let mut profile = Profile::empty();
        profile
            .read_denies(&[format!("!{rule}")])
            .expect("a read deny");
        assert_eq!(
            profile.text(),
            format!(
                "(deny file-read* file-read-metadata {filter})\n(deny file-write-unlink {filter})\n"
            ),
            "{rule}"
        );
    }
}

#[test]
fn a_quote_and_a_backslash_in_a_path_are_escaped() {
    assert_eq!(escape("a\"b\\c"), "a\\\"b\\\\c");
    assert_eq!(
        regex_escape("a.b(c)[d]{e}|^$+\\"),
        "a\\.b\\(c\\)\\[d\\]\\{e\\}\\|\\^\\$\\+\\\\"
    );
    // In a regex these two are quantifiers. Left alone, `a*b?c` would match
    // `aaabc` and not the name it was written for.
    assert_eq!(regex_escape("a*b?c"), "a\\*b\\?c");
    assert_eq!(
        subpath(Path::new("/cw-golden/a\"b")).expect("a subpath"),
        "(subpath \"/cw-golden/a\\\"b\")"
    );
    assert_eq!(
        literal(Path::new("/cw-golden/a\\b")).expect("a literal"),
        "(literal \"/cw-golden/a\\\\b\")"
    );
    let mut profile = Profile::empty();
    profile
        .write_rules(&rules(&["/cw-golden/a\"b/**", "!/cw-golden/q\"/*.x"]), None)
        .expect("write rules");
    assert_eq!(
        profile.text(),
        "(allow file-write* (subpath \"/cw-golden/a\\\"b\"))\n\
         (deny file-write* (regex \"^/[Cc][Ww]-[Gg][Oo][Ll][Dd][Ee][Nn]/[Qq]\\\"/[^/]*\\\\.[Xx]$\"))\n"
    );
}

#[test]
fn every_path_is_written_at_its_physical_location() {
    let (_dir, root) = root();
    fs::create_dir(root.join("real")).expect("a directory");
    symlink(root.join("real"), root.join("alias")).expect("a link to it");
    let alias = root.join("alias");
    let real = text(&root.join("real")).to_owned();

    let mut profile = Profile::empty();
    profile
        .write_rules(&[format!("{}/**", alias.display())], None)
        .expect("write rules");
    profile
        .read_denies(&[format!("!{}/**/*.key", alias.display())])
        .expect("read denies");
    profile
        .mask_files(&[alias.join("later")])
        .expect("a file mask");

    let written = profile.text();
    assert!(
        written.starts_with(&format!("(allow file-write* (subpath \"{real}\"))\n")),
        "{written}"
    );
    assert!(!written.contains("alias"), "{written}");
    assert!(
        written.ends_with(&format!(
            "(deny file-read* file-read-metadata file-write* (literal \"{real}/later\"))\n"
        )),
        "{written}"
    );
    assert_eq!(
        subpath(&alias).expect("a subpath"),
        format!("(subpath \"{real}\")")
    );
}

/// Only a rule's own text holds wildcards. A `*` or a `?` in the directory
/// its prefix resolves to is part of that directory's name.
#[test]
fn a_wildcard_character_in_a_resolved_directory_name_is_itself() {
    for name in ["a*", "a?", "**"] {
        let (_dir, root) = root();
        let target = root.join(name);
        fs::create_dir(&target).expect("the directory");
        fs::create_dir(root.join("ab")).expect("a sibling the name would match as a glob");
        fs::write(target.join("one.key"), b"").expect("a file a glob denies");
        symlink(&target, root.join("link")).expect("a link to the directory");
        let link = text(&root.join("link")).to_owned();
        let subpath = format!("(subpath \"{}\")", target.display());

        let mut profile = Profile::empty();
        profile
            .write_rules(&rules(&[&link, &format!("{link}/**")]), None)
            .expect("write rules");
        profile
            .read_denies(&[format!("!{link}/**")])
            .expect("a read deny");
        assert_eq!(
            profile.text(),
            format!(
                "(allow file-write* {subpath})\n(allow file-write* {subpath})\n\
                 (deny file-read* file-read-metadata {subpath})\n(deny file-write-unlink {subpath})\n"
            )
        );

        let mut profile = Profile::empty();
        profile
            .read_denies(&[format!("!{link}/*.key")])
            .expect("a glob read deny");
        let literal = name
            .replace('a', "[Aa]")
            .replace('*', "\\\\*")
            .replace('?', "\\\\?");
        assert!(
            profile
                .text()
                .contains(&format!("/{literal}/[^/]*\\\\.[Kk][Ee][Yy]$\")")),
            "{}",
            profile.text()
        );

        let reaches =
            |path: &Path| deny_rule_reaches(&format!("{link}/**"), path).expect("an absolute rule");
        assert!(reaches(&target) && reaches(&target.join("one.key")));
        assert!(!reaches(&root) && !reaches(&root.join("ab")));

        let mut profile = Profile::empty();
        profile
            .pin_denied_ancestors(
                &[],
                &rules(&[&format!("{}/**", root.display()), &format!("!{link}/*.key")]),
                &[],
            )
            .expect("pins");
        assert_eq!(
            profile.text(),
            format!(
                "(deny file-write* (literal \"{}\"))\n(deny file-write* (literal \"{}\"))\n",
                root.display(),
                target.display()
            )
        );
    }
}

#[test]
fn a_prefix_that_resolves_to_the_root_is_joined_with_one_slash() {
    let mut profile = Profile::empty();
    profile
        .read_denies(&rules(&["!/usr/../*.x", "!/usr/../**/.x/**"]))
        .expect("read denies");
    assert_eq!(
        profile.text(),
        "(deny file-read* file-read-metadata (regex \"^/[^/]*\\\\.[Xx]$\"))\n\
         (deny file-write-unlink (regex \"^/[^/]*\\\\.[Xx]$\"))\n\
         (deny file-read* file-read-metadata (regex \"^/(.*/)?\\\\.[Xx](/.*)?$\"))\n\
         (deny file-write-unlink (regex \"^/(.*/)?\\\\.[Xx](/.*)?$\"))\n"
    );
}

#[test]
fn a_scoped_write_rule_is_written_as_given_when_it_keeps_its_path() {
    let (_dir, root) = root();
    fs::create_dir(root.join("docs")).expect("a directory");
    let listed = rules(&[
        &format!("{}/docs/**", root.display()),
        &format!("{}/docs/*.md", root.display()),
        &format!("{}/new/deep/**", root.display()),
    ]);
    let scope = WriteScope {
        root: &root,
        rules: &listed,
    };

    let mut profile = Profile::empty();
    profile
        .write_rules(&listed, Some(&scope))
        .expect("scoped rules");

    assert!(
        profile.text().starts_with(&format!(
            "(allow file-write* (subpath \"{}/docs\"))\n",
            root.display()
        )),
        "{}",
        profile.text()
    );
    assert_eq!(profile.text().lines().count(), 3);
}

/// Each rule is listed in the scope and would land somewhere other than
/// where it is written.
#[test]
fn a_scoped_write_rule_whose_physical_path_leaves_its_scope_is_refused() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir(&workspace).expect("the scope's root");
    fs::create_dir(&outside).expect("a directory outside it");
    fs::create_dir(workspace.join("inside")).expect("a directory inside it");
    symlink(&outside, workspace.join("out")).expect("a link out of the scope");
    symlink(workspace.join("inside"), workspace.join("in")).expect("a link within the scope");
    symlink(root.join("nowhere"), workspace.join("dangling")).expect("a dangling link");

    let refused = [
        format!("{}/out", workspace.display()),
        format!("{}/out/**", workspace.display()),
        format!("{}/out/*.md", workspace.display()),
        format!("{}/out/new/file", workspace.display()),
        format!("{}/in/**", workspace.display()),
        format!("{}/dangling/**", workspace.display()),
        format!("{}/dangling/new", workspace.display()),
        format!("{}/inside/../../outside/**", workspace.display()),
        format!("{}/missing/../x", workspace.display()),
        format!("{}/**", outside.display()),
        "/**".to_owned(),
    ];
    for rule in refused {
        let listed = [rule.clone()];
        let scope = WriteScope {
            root: &workspace,
            rules: &listed,
        };
        let mut profile = Profile::empty();
        let error = profile
            .write_rules(&listed, Some(&scope))
            .expect_err("a rule that leaves its scope");
        assert!(matches!(error, Error::Scope { .. }), "{rule}: {error:?}");
        assert_eq!(profile.text(), "", "nothing is written for {rule}");
    }
}

/// A rule the scope does not list is the caller's own grant: it is resolved
/// and granted where it physically is.
#[test]
fn a_write_rule_outside_the_scope_list_is_resolved_instead() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir(&workspace).expect("the scope's root");
    fs::create_dir(&outside).expect("a directory outside it");
    symlink(&outside, workspace.join("out")).expect("a link out of the scope");
    let listed = rules(&[&format!("{}/**", workspace.display())]);
    let scope = WriteScope {
        root: &workspace,
        rules: &listed,
    };

    let mut profile = Profile::empty();
    profile
        .write_rules(&[format!("{}/out/**", workspace.display())], Some(&scope))
        .expect("an unlisted rule");

    assert_eq!(
        profile.text(),
        format!("(allow file-write* (subpath \"{}\"))\n", outside.display())
    );
}

#[test]
fn a_relative_rule_or_path_is_refused() {
    let mut profile = Profile::empty();
    let scope = WriteScope {
        root: Path::new("/cw-golden"),
        rules: &rules(&["ws/**"]),
    };
    let errors = [
        profile.write_rules(&rules(&["ws/**"]), None),
        profile.write_rules(&rules(&["ws/**"]), Some(&scope)),
        profile.write_rules(&rules(&["!ws/**"]), None),
        profile.read_denies(&rules(&["!ws/*.key"])),
        profile
            .pin_denied_ancestors(&rules(&["!ws"]), &[], &[])
            .map(|_unlisted| ()),
        profile.mask_subpaths(&[PathBuf::from("ws")]),
        profile.mask_files(&[PathBuf::from("ws")]),
        profile.read_boundary(ReadBoundary {
            denied_subpaths: &[PathBuf::from("ws")],
            readable_subpaths: &[],
            readable_files: &[],
        }),
        subpath(Path::new("ws")).map(|_filter| ()),
        deny_rule_reaches("ws/**", Path::new("/ws")).map(|_reaches| ()),
    ];
    for error in errors {
        let error = error.expect_err("a relative path");
        assert!(matches!(error, Error::Relative { .. }), "{error:?}");
    }
    assert_eq!(profile.text(), "");
}

/// macOS file systems refuse a name that is not UTF-8, so only Linux can
/// make the directory this needs.
#[cfg(target_os = "linux")]
#[test]
fn a_physical_path_that_is_not_utf8_is_refused_not_respelled() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let (_dir, root) = root();
    let odd = root.join(OsStr::from_bytes(b"caf\xe9"));
    fs::create_dir(&odd).expect("a directory whose name is not UTF-8");
    symlink(&odd, root.join("alias")).expect("a link with a UTF-8 name");
    let alias = root.join("alias");

    let mut profile = Profile::empty();
    let errors = [
        profile.read_denies(&[format!("!{}/**", alias.display())]),
        profile.write_rules(&[format!("{}/**", alias.display())], None),
        profile.mask_files(&[alias.join("key")]),
        subpath(&alias).map(|_filter| ()),
    ];
    for error in errors {
        let error = error.expect_err("a path that is not UTF-8");
        assert!(matches!(error, Error::NotText { .. }), "{error:?}");
    }
    assert_eq!(profile.text(), "");
}

#[test]
fn the_writable_directories_above_a_denied_path_are_pinned() {
    let (_dir, root) = root();
    let workspace = root.join("ws");
    fs::create_dir_all(workspace.join("a/b/.git")).expect("a nested directory");
    fs::create_dir_all(workspace.join("c/d")).expect("another");
    fs::write(workspace.join("c/d/.env"), b"").expect("a file a glob denies");
    fs::write(workspace.join(".env"), b"").expect("one at the top");
    fs::create_dir_all(workspace.join("vault/keys")).expect("a directory a read rule denies");
    let modify = rules(&[
        &format!("{}/**", workspace.display()),
        &format!("!{}/a/b/.git/**", workspace.display()),
        &format!("!{}/**/.env", workspace.display()),
        &format!("!{}/absent/pointer", workspace.display()),
    ]);
    let read = rules(&[&format!("!{}/vault/keys/**", workspace.display())]);

    let mut profile = Profile::empty();
    let unlisted = profile
        .pin_denied_ancestors(&read, &modify, &[])
        .expect("pins");

    let pin = |path: &str| {
        format!(
            "(deny file-write* (literal \"{}\"))\n",
            workspace.join(path).display()
        )
    };
    assert_eq!(unlisted, Vec::<PathBuf>::new());
    assert_eq!(
        profile.text(),
        [
            // The workspace itself, above every deny in it.
            format!("(deny file-write* (literal \"{}\"))\n", workspace.display()),
            // Above the subtree deny; the denied directory is not pinned.
            pin("a"),
            pin("a/b"),
            // Above the one existing match of the glob below the top.
            pin("c"),
            pin("c/d"),
            // Above the read deny; the denied directory is not pinned.
            pin("vault"),
        ]
        .concat(),
        "an absent path and its absent parent get no pin"
    );
}

/// The pins and the emitted regex agree on a name that holds a newline.
#[test]
fn what_holds_a_match_with_a_newline_in_its_name_is_pinned() {
    let (_dir, root) = root();
    fs::create_dir(root.join("a")).expect("a directory");
    fs::write(root.join("a/key\n1"), b"").expect("a file the glob denies");
    let modify = rules(&[
        &format!("{}/**", root.display()),
        &format!("!{}/**/key**", root.display()),
    ]);

    let mut profile = Profile::empty();
    profile
        .pin_denied_ancestors(&[], &modify, &[])
        .expect("pins");

    assert!(
        profile.text().contains(&format!(
            "(deny file-write* (literal \"{}\"))\n",
            root.join("a").display()
        )),
        "{}",
        profile.text()
    );
}

/// The pins follow the case folding of the volume and of `rule::Glob` for
/// letters outside ASCII too.
#[test]
fn what_holds_a_match_in_another_case_is_pinned() {
    let (_dir, root) = root();
    for name in ["a/caf\u{e9}", "b/caf\u{c9}", "c/CAF\u{c9}", "d/cafe"] {
        let path = root.join(name);
        fs::create_dir(path.parent().expect("a holder")).expect("a directory");
        fs::write(path, b"").expect("a file in it");
    }
    let modify = rules(&[
        &format!("{}/**", root.display()),
        &format!("!{}/**/caf\u{e9}", root.display()),
    ]);

    let mut profile = Profile::empty();
    profile
        .pin_denied_ancestors(&[], &modify, &[])
        .expect("pins");

    let pin = |path: &Path| format!("(deny file-write* (literal \"{}\"))\n", path.display());
    assert_eq!(
        profile.text(),
        [
            pin(&root),
            pin(&root.join("a")),
            pin(&root.join("b")),
            pin(&root.join("c")),
        ]
        .concat()
    );
}

/// A trailing `/**` after a wildcard matches the path before it, so what
/// holds that path is pinned even when nothing is beneath it.
#[test]
fn what_holds_an_empty_directory_or_a_file_a_subtree_glob_denies_is_pinned() {
    let (_dir, root) = root();
    fs::create_dir_all(root.join("a/b/.git")).expect("an empty denied directory");
    fs::create_dir_all(root.join("c/d")).expect("a directory for the file");
    fs::write(root.join("c/d/.git"), b"").expect("a denied file");
    fs::write(root.join("c/.gitignore"), b"").expect("a longer name");
    let modify = rules(&[
        &format!("{}/**", root.display()),
        &format!("!{}/**/.git/**", root.display()),
    ]);

    let mut profile = Profile::empty();
    profile
        .pin_denied_ancestors(&[], &modify, &[])
        .expect("pins");

    let pin = |path: &Path| format!("(deny file-write* (literal \"{}\"))\n", path.display());
    assert_eq!(
        profile.text(),
        [
            pin(&root),
            pin(&root.join("a")),
            pin(&root.join("a/b")),
            pin(&root.join("c")),
            pin(&root.join("c/d")),
        ]
        .concat()
    );
}

#[test]
fn a_scratch_root_makes_what_is_beneath_it_writable_but_not_itself() {
    let (_dir, root) = root();
    fs::create_dir_all(root.join("run/job/secret")).expect("a nested directory");
    let read = rules(&[&format!("!{}/run/job/secret/**", root.display())]);

    let mut none = Profile::empty();
    none.pin_denied_ancestors(&read, &[], &[]).expect("pins");
    let mut scratch = Profile::empty();
    scratch
        .pin_denied_ancestors(&read, &[], std::slice::from_ref(&root))
        .expect("pins");

    assert_eq!(
        none.text(),
        "",
        "nothing is writable without a rule or a scratch root"
    );
    assert_eq!(
        scratch.text(),
        format!(
            "(deny file-write* (literal \"{0}/run\"))\n(deny file-write* (literal \"{0}/run/job\"))\n",
            root.display()
        )
    );
}

/// A scratch root is resolved like every other path of the profile. One
/// spelled through a link names the same tree, and its pins are written.
#[test]
fn a_scratch_root_spelled_through_a_link_pins_the_same_tree() {
    let (_dir, root) = root();
    fs::create_dir_all(root.join("real/job/secret")).expect("a nested directory");
    symlink(root.join("real"), root.join("link")).expect("a link to it");
    let read = rules(&[&format!("!{}/real/job/secret/**", root.display())]);

    let mut direct = Profile::empty();
    direct
        .pin_denied_ancestors(&read, &[], &[root.join("real")])
        .expect("pins");
    let mut linked = Profile::empty();
    linked
        .pin_denied_ancestors(&read, &[], &[root.join("link")])
        .expect("pins");
    let relative = Profile::empty().pin_denied_ancestors(&read, &[], &[PathBuf::from("real")]);

    assert_eq!(
        direct.text(),
        format!(
            "(deny file-write* (literal \"{}/real/job\"))\n",
            root.display()
        )
    );
    assert_eq!(linked.text(), direct.text());
    assert!(
        matches!(relative, Err(Error::Relative { .. })),
        "{relative:?}"
    );
}

#[test]
fn a_directory_that_cannot_be_listed_is_skipped_and_reported() {
    let (_dir, root) = root();
    let workspace = root.join("ws");
    fs::create_dir_all(workspace.join("closed/inner")).expect("a directory to close");
    fs::create_dir_all(workspace.join("open")).expect("its sibling");
    fs::write(workspace.join("open/.env"), b"").expect("a match beside it");
    let closed = workspace.join("closed");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).expect("close it");
    let modify = rules(&[
        &format!("{}/**", workspace.display()),
        &format!("!{}/**/.env", workspace.display()),
    ]);

    let mut profile = Profile::empty();
    let unlisted = profile.pin_denied_ancestors(&[], &modify, &[]);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).expect("reopen it");

    assert_eq!(unlisted.expect("pins"), [closed]);
    assert!(
        profile.text().contains(&format!(
            "(deny file-write* (literal \"{}/open\"))\n",
            workspace.display()
        )),
        "{}",
        profile.text()
    );
}

#[test]
fn loopback_repeats_the_socket_denies_written_before_it() {
    let mut profile = Profile::empty();
    profile
        .mask_subpaths(&[PathBuf::from("/cw-golden/agent")])
        .expect("a mask");
    let before = profile.text().to_owned();
    profile.network(Network::Loopback);

    assert_eq!(
        before,
        "(deny file-read* file-read-metadata file-write* (subpath \"/cw-golden/agent\"))\n\
         (deny network-outbound (remote unix-socket (subpath \"/cw-golden/agent\")))\n"
    );
    assert_eq!(
        &profile.text()[before.len()..],
        "(deny network*)\n\
         (allow network* (local ip \"localhost:*\"))\n\
         (allow network* (remote ip \"localhost:*\"))\n\
         (allow network* (local unix-socket))\n\
         (allow network* (remote unix-socket))\n\
         (deny network-outbound (remote unix-socket (subpath \"/cw-golden/agent\")))\n"
    );

    let mut none = Profile::empty();
    none.network(Network::None);
    assert_eq!(none.text(), "(deny network*)\n");
}

/// A clause is repeated whole. A masked path that holds a newline spans two
/// lines of the profile, and repeating its first line alone would leave a
/// string open.
#[test]
fn loopback_repeats_a_socket_deny_whose_path_spans_lines_whole() {
    let mut profile = Profile::empty();
    profile.raw("; (deny network-outbound (a comment is not a clause))\n");
    profile
        .mask_subpaths(&[PathBuf::from(
            "/cw-golden/new\nline (deny network-outbound \"x",
        )])
        .expect("a mask");
    let before = profile.text().len();
    profile.network(Network::Loopback);

    assert_eq!(
        &profile.text()[before..],
        "(deny network*)\n\
         (allow network* (local ip \"localhost:*\"))\n\
         (allow network* (remote ip \"localhost:*\"))\n\
         (allow network* (local unix-socket))\n\
         (allow network* (remote unix-socket))\n\
         (deny network-outbound (remote unix-socket (subpath \"/cw-golden/new\nline (deny network-outbound \\\"x\")))\n"
    );
}

#[test]
fn a_read_boundary_lets_resolution_through_the_denied_directories_only() {
    let mut profile = Profile::empty();
    profile
        .read_boundary(ReadBoundary {
            denied_subpaths: &[
                PathBuf::from("/cw-golden/state"),
                PathBuf::from("/cw-golden/other"),
            ],
            readable_subpaths: &[
                PathBuf::from("/cw-golden/state/plugins/mine"),
                PathBuf::from("/cw-golden/elsewhere"),
            ],
            readable_files: &[PathBuf::from("/cw-golden/state/sessions/one.json")],
        })
        .expect("a read boundary");

    // Each denied tree is held in place as well, but for the readable tree
    // inside it. A readable file stays held.
    assert_eq!(
        profile.text(),
        "(deny file-read* file-read-metadata (subpath \"/cw-golden/state\"))\n\
         (deny file-write-unlink (require-all (subpath \"/cw-golden/state\") \
         (require-not (subpath \"/cw-golden/state/plugins/mine\"))))\n\
         (deny file-read* file-read-metadata (subpath \"/cw-golden/other\"))\n\
         (deny file-write-unlink (subpath \"/cw-golden/other\"))\n\
         (allow file-read-metadata (literal \"/cw-golden/state\"))\n\
         (allow file-read-metadata (literal \"/cw-golden/state/plugins\"))\n\
         (allow file-read-metadata (literal \"/cw-golden/state/sessions\"))\n\
         (allow file-read* file-read-metadata (subpath \"/cw-golden/state/plugins/mine\"))\n\
         (allow file-read* file-read-metadata (subpath \"/cw-golden/elsewhere\"))\n\
         (allow file-read* file-read-metadata (literal \"/cw-golden/state/sessions/one.json\"))\n"
    );
}

#[test]
fn a_deny_rule_reaches_a_path_at_or_beneath_its_literal_prefix() {
    let reaches = |rule: &str, path: &str| {
        deny_rule_reaches(rule, Path::new(path)).expect("an absolute rule")
    };
    assert!(reaches("/cw-golden/lib/keys/**", "/cw-golden/lib/keys"));
    assert!(reaches("/cw-golden/lib", "/cw-golden/lib/keys"));
    assert!(!reaches("/cw-golden/lib/keys/**", "/cw-golden/lib"));
    assert!(!reaches("/cw-golden/lib/keysmith", "/cw-golden/lib/keys"));
    // A glob answers for the whole directory above its first wildcard.
    assert!(reaches("/cw-golden/lib/*", "/cw-golden/lib/keys"));
    assert!(reaches("/cw-golden/lib/Key*", "/cw-golden/lib/other"));
}

/// A glob deny at or above a scratch root pins what holds its matches there,
/// as it does beneath a write rule.
#[test]
fn what_holds_a_glob_match_beneath_a_scratch_root_is_pinned() {
    let (_dir, root) = root();
    let scratch = root.join("scratch");
    fs::create_dir_all(scratch.join("a/b")).expect("a nested directory");
    fs::create_dir(scratch.join("c")).expect("a directory with no match");
    fs::write(scratch.join("a/b/one.key"), b"").expect("the match");
    for rule_root in [&scratch, &root] {
        let mut profile = Profile::empty();
        profile
            .pin_denied_ancestors(
                &[format!("!{}/**/*.key", rule_root.display())],
                &[],
                std::slice::from_ref(&scratch),
            )
            .expect("pins");
        assert_eq!(
            profile.text(),
            format!(
                "(deny file-write* (literal \"{0}/a\"))\n(deny file-write* (literal \"{0}/a/b\"))\n",
                scratch.display()
            )
        );
    }
}

/// A mask and a read boundary hold the directories above their paths, before
/// their own clauses.
#[test]
fn a_mask_and_a_read_boundary_pin_the_directories_above_them() {
    let (_dir, root) = root();
    let holder = root.join("a*/b");
    fs::create_dir_all(holder.join("tree")).expect("a directory");
    let tree = [holder.join("tree")];
    let mut masked = Profile::empty();
    masked.mask_subpaths(&tree).expect("a mask");
    let mut file = Profile::empty();
    file.mask_files(&[holder.join("absent")]).expect("a mask");
    let mut boundary = Profile::empty();
    boundary
        .read_boundary(ReadBoundary {
            denied_subpaths: &tree,
            readable_subpaths: &[],
            readable_files: &[],
        })
        .expect("a boundary");

    let pin = |path: &Path| format!("(deny file-write* (literal \"{}\"))\n", path.display());
    let own = holder.display();
    for (profile, clauses) in [
        (
            masked,
            format!(
                "(deny file-read* file-read-metadata file-write* (subpath \"{own}/tree\"))\n\
                 (deny network-outbound (remote unix-socket (subpath \"{own}/tree\")))\n"
            ),
        ),
        (
            file,
            format!(
                "(deny file-read* file-read-metadata file-write* (literal \"{own}/absent\"))\n"
            ),
        ),
        (
            boundary,
            format!(
                "(deny file-read* file-read-metadata (subpath \"{own}/tree\"))\n\
                 (deny file-write-unlink (subpath \"{own}/tree\"))\n"
            ),
        ),
    ] {
        let pins = [&root, &root.join("a*"), &holder]
            .map(|path| pin(path))
            .concat();
        assert!(
            profile.text().ends_with(&format!("{pins}{clauses}")),
            "{}",
            profile.text()
        );
        assert!(!profile.text().contains(&pin(Path::new("/"))));
        assert!(!profile.text().contains(&pin(&holder.join("tree"))));
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn off_macos_there_is_no_seatbelt_and_no_command() {
    assert_eq!(probe(), Probe::NotMacos);
    assert!(!probe().available());
    let error = Profile::deny_default()
        .confine("/bin/true", [""; 0])
        .expect_err("no sandbox-exec");
    assert!(matches!(error, Error::Wrapper { .. }), "{error:?}");
}

#[cfg(target_os = "macos")]
#[test]
fn the_command_is_the_trusted_wrapper_with_the_profile_inline() {
    assert!(!matches!(probe(), Probe::NotMacos | Probe::Absent(_)));
    let mut profile = Profile::empty();
    profile.raw("(version 1)\n(allow default)\n");

    let command = profile
        .confine("/bin/echo", ["one", "two"])
        .expect("the wrapper");

    assert_eq!(command.get_program(), cw_sandbox::seatbelt::WRAPPER);
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        [
            "-p",
            "(version 1)\n(allow default)\n",
            "--",
            "/bin/echo",
            "one",
            "two"
        ]
    );
}

/// A character literal is one value: the parenthesis, quote or semicolon in
/// it opens nothing, so the denies after it are still found.
#[test]
fn a_character_literal_does_not_hide_a_later_deny() {
    let deny = "(deny network-outbound (remote unix-socket (subpath \"/cw-absent\")))";
    for literal in ["#\\(", "#\\\"", "#\\;"] {
        let mut profile = Profile::deny_default();
        profile.raw(&format!("(define marker {literal})\n"));
        profile
            .mask_subpaths(&[PathBuf::from("/cw-absent")])
            .expect("an absolute path");
        profile.network(Network::Loopback);

        assert_eq!(profile.text().matches(deny).count(), 2, "{literal}");
    }
}

#[test]
fn a_readable_tree_excludes_nested_denies_but_allows_a_deeper_island() {
    let mut profile = Profile::empty();
    profile
        .read_boundary(ReadBoundary {
            denied_subpaths: &[PathBuf::from("/cw-golden/tree/private")],
            readable_subpaths: &[
                PathBuf::from("/cw-golden/tree"),
                PathBuf::from("/cw-golden/tree/private/public"),
            ],
            readable_files: &[],
        })
        .expect("nested boundary");
    assert!(profile.text().contains(concat!(
        r#"(allow file-read* file-read-metadata (require-all (subpath "/cw-golden/tree") "#,
        r#"(require-not (subpath "/cw-golden/tree/private"))))"#
    )));
    assert!(profile.text().contains(
        r#"(allow file-read* file-read-metadata (subpath "/cw-golden/tree/private/public"))"#
    ));
}
