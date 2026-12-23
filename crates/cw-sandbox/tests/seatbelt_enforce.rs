//! What the kernel does to a child under a Seatbelt profile.
//!
//! Every test here starts a real child through `sandbox-exec` and asserts
//! on what it could and could not do. A host that cannot apply a profile,
//! a process already inside a Seatbelt sandbox for one, skips them with a
//! `SKIP:` line; the macOS CI job sets `CW_SANDBOX_REQUIRE_SEATBELT=1`,
//! which turns that skip into a failure.

#![cfg(target_os = "macos")]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "enforcement fixture: builds the trees a confined child is pointed at, reads back \
              what it left, and reads the one switch that makes a skip a failure"
)]

use cw_sandbox::seatbelt::{
    Network, Probe, Profile, ReadBoundary, escape, probe, probe_once, regex_escape,
};
use cw_supervise::{Cap, End, Run};
use std::fs;
use std::io::{self, Write as _};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Set to `1` in CI so a host that cannot apply a profile fails these
/// tests instead of skipping them.
const REQUIRE: &str = "CW_SANDBOX_REQUIRE_SEATBELT";

/// Where a macOS program runs from: binaries, frameworks and the loader's
/// cache. Test data, not a list the crate ships.
const RUNTIME: &str = "(subpath \"/usr\") (subpath \"/bin\") (subpath \"/sbin\") \
                       (subpath \"/System\") (subpath \"/Library/Apple\") \
                       (subpath \"/private/var/db/dyld\") (literal \"/dev/null\")";

/// Shell functions that print `name=status` for one look at one path.
const LOOKS: &str = "look() { /usr/bin/stat -f %z \"$2\" >/dev/null; echo \"$1=$?\"; }; \
                     read_it() { cat \"$2\"; echo \"$1=$?\"; }; \
                     list() { ls \"$2\"; echo \"$1=$?\"; }; ";

/// What a confined shell script did: its exit status and both streams.
struct Ran {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Whether Seatbelt can confine a child here. Prints why not.
fn seatbelt_or_skip(test: &str) -> bool {
    let found = probe();
    if found.available() {
        return true;
    }
    let required = std::env::var_os(REQUIRE).is_some_and(|value| value == "1");
    assert!(
        !required,
        "{REQUIRE}=1 and Seatbelt cannot confine a child: {found:?}"
    );
    writeln!(io::stderr(), "SKIP: {test}: {found:?}").expect("report the skip");
    false
}

/// A temporary root as the kernel names it.
fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temporary root");
    let physical = dir.path().canonicalize().expect("resolve the root");
    (dir, physical)
}

fn rules(rules: &[String]) -> Vec<String> {
    rules.to_vec()
}

/// A profile that allows everything but writes, for tests that add rules
/// to an otherwise open host.
fn open_but_read_only() -> Profile {
    let mut profile = Profile::empty();
    profile.raw(
        "(version 1)\n(allow default)\n(deny file-write*)\n\
         (allow file-write* (literal \"/dev/null\"))\n",
    );
    profile
}

/// Run `script` with `/bin/sh` under `profile`.
fn run(profile: &Profile, script: &str) -> Ran {
    let mut command = profile
        .confine("/bin/sh", ["-c", script])
        .expect("the trusted wrapper");
    // A shell reads its working directory when it starts, and the test
    // process's own is not readable under every profile here.
    command.env("PATH", "/usr/bin:/bin").current_dir("/");
    let outcome = Run::new(command, Duration::from_secs(30))
        .stdout(Cap::truncate(64 << 10))
        .stderr(Cap::truncate(64 << 10))
        .run()
        .expect("start sandbox-exec");
    let status = match outcome.end {
        End::Exited(status) => status.code(),
        End::TimedOut | End::OutputLimit | End::Interrupted(_) => {
            panic!("the confined child did not exit: {:?}", outcome.end)
        }
    };
    Ran {
        status,
        stdout: String::from_utf8_lossy(&outcome.stdout.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&outcome.stderr.bytes).into_owned(),
    }
}

/// The lines a script printed with `echo name=$?`, as `name=status` pairs.
fn results(ran: &Ran) -> Vec<&str> {
    ran.stdout
        .lines()
        .filter(|line| line.contains('='))
        .collect()
}

fn quoted(path: &Path) -> String {
    format!("'{}'", path.display())
}

#[test]
fn the_probe_applies_a_profile_here() {
    if !seatbelt_or_skip("the_probe_applies_a_profile_here") {
        return;
    }
    assert_eq!(probe(), Probe::Applied);
    let remembered = probe_once();
    assert_eq!(*remembered, Probe::Applied);
    assert!(std::ptr::eq(remembered, probe_once()), "asked once");
}

#[test]
fn write_rules_decide_in_rule_order() {
    if !seatbelt_or_skip("write_rules_decide_in_rule_order") {
        return;
    }
    let (_dir, root) = root();
    let workspace = root.join("ws");
    fs::create_dir_all(workspace.join("locked/open")).expect("the tree");
    fs::create_dir(root.join("outside")).expect("a directory with no rule");
    let modify = rules(&[
        format!("{}/**", workspace.display()),
        format!("!{}/locked/**", workspace.display()),
        format!("{}/locked/open/**", workspace.display()),
        format!("!{}/**/*.lock", workspace.display()),
    ]);
    let mut profile = open_but_read_only();
    profile.write_rules(&modify, None).expect("write rules");

    let ran = run(
        &profile,
        &format!(
            "cd {}; \
             touch ws/made; echo granted=$?; \
             touch ws/locked/made; echo denied=$?; \
             touch ws/locked/open/made; echo reopened=$?; \
             touch ws/locked/open/a.lock; echo glob=$?; \
             touch ws/locked/open/A.LOCK; echo glob_other_case=$?; \
             touch outside/made; echo unruled=$?",
            quoted(&root)
        ),
    );

    assert_eq!(
        results(&ran),
        [
            "granted=0",
            "denied=1",
            "reopened=0",
            "glob=1",
            "glob_other_case=1",
            "unruled=1"
        ],
        "{}",
        ran.stderr
    );
    assert!(workspace.join("made").exists() && workspace.join("locked/open/made").exists());
    assert!(!workspace.join("locked/made").exists() && !root.join("outside/made").exists());
}

/// The three rule clauses with a caller's re-allow between them: the read
/// deny comes last and still denies, and the writable directory above the
/// denied one cannot be moved aside.
#[test]
fn a_read_deny_after_a_callers_reallow_still_denies() {
    if !seatbelt_or_skip("a_read_deny_after_a_callers_reallow_still_denies") {
        return;
    }
    let (_dir, root) = root();
    let workspace = root.join("ws");
    let secret = workspace.join("sub/secret");
    fs::create_dir_all(&secret).expect("the denied directory");
    fs::write(secret.join("key"), b"hidden\n").expect("the denied file");
    fs::write(workspace.join("sub/plain"), b"shown\n").expect("its sibling");
    let modify = rules(&[format!("{}/**", workspace.display())]);
    let read = rules(&[format!("!{}/**", secret.display())]);
    let reallow = format!("(allow file-read* (subpath \"{}\"))\n", secret.display());
    let script = format!(
        "cd {}; \
         cat ws/sub/secret/key; echo read=$?; \
         cat ws/sub/plain; echo sibling=$?; \
         mv ws/sub ws/moved; echo move_ancestor=$?; \
         touch ws/sub/made; echo write_beneath=$?",
        quoted(&root)
    );

    let mut profile = open_but_read_only();
    profile.write_rules(&modify, None).expect("write rules");
    profile
        .pin_denied_ancestors(&read, &modify, &[])
        .expect("pins");
    profile.raw(&reallow);
    profile.read_denies(&read).expect("read denies");
    let ran = run(&profile, &script);

    assert_eq!(
        results(&ran),
        ["read=1", "sibling=0", "move_ancestor=1", "write_beneath=0"],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("hidden"), "{}", ran.stdout);
    assert!(workspace.join("sub").is_dir() && !workspace.join("moved").exists());

    // The order is what decides it: the same clauses with the re-allow
    // last let the read through.
    let mut reordered = open_but_read_only();
    reordered.write_rules(&modify, None).expect("write rules");
    reordered.read_denies(&read).expect("read denies");
    reordered.raw(&reallow);
    let ran = run(&reordered, &script);
    assert!(ran.stdout.contains("hidden\nread=0"), "{}", ran.stdout);
}

/// Seatbelt matches names, so a read-denied entry that could be renamed
/// would be readable under its new name. A read deny alone leaves the entry
/// free to be renamed; the read-deny clause here refuses the rename as well.
#[test]
fn a_read_denied_entry_in_a_writable_tree_cannot_be_moved_out_of_its_deny() {
    if !seatbelt_or_skip("a_read_denied_entry_in_a_writable_tree_cannot_be_moved_out_of_its_deny") {
        return;
    }
    let (_dir, root) = root();
    let workspace = root.join("ws");
    let secret = workspace.join("sub/secret");
    fs::create_dir_all(secret.join("inner")).expect("the denied directory");
    fs::create_dir_all(workspace.join("sub/other")).expect("a directory to swap it with");
    fs::write(secret.join("key"), b"hidden\n").expect("the denied file");
    fs::write(secret.join("inner/deep"), b"hidden\n").expect("a denied file below it");
    fs::write(workspace.join("sub/.env"), b"hidden\n").expect("a file a glob denies");
    // `renameatx_np` with `RENAME_SWAP`: the two names change places in one
    // call, which `mv` cannot ask for.
    fs::write(
        root.join("swap.pl"),
        "my ($from, $to) = (\"sub/secret\", \"sub/other\");\n\
         exit(syscall(488, -2, $from, -2, $to, 2) == 0 ? 0 : 1);\n",
    )
    .expect("the swap script");
    let modify = rules(&[format!("{}/**", workspace.display())]);
    let read = rules(&[
        format!("!{}/**", secret.display()),
        format!("!{}/**/.env", workspace.display()),
    ]);
    let script = format!(
        "cd {}/ws; \
         mv sub/secret sub/renamed; echo rename=$?; \
         mv sub/secret/key key2; echo move_file_out=$?; \
         mv sub/secret/inner inner2; echo move_directory_out=$?; \
         /usr/bin/perl ../swap.pl; echo swap=$?; \
         mv sub/.env sub/env.txt; echo rename_glob_match=$?; \
         ln sub/secret/key hard; echo hard_link=$?; \
         cat sub/renamed/key key2 inner2/deep sub/other/key sub/env.txt hard; echo read=$?; \
         echo more >> sub/secret/key; echo append=$?; \
         echo new > sub/secret/made; echo create_inside=$?; \
         rm sub/secret/made; echo remove_inside=$?",
        quoted(&root)
    );

    let mut profile = open_but_read_only();
    profile.write_rules(&modify, None).expect("write rules");
    profile
        .pin_denied_ancestors(&read, &modify, &[])
        .expect("pins");
    profile.read_denies(&read).expect("read denies");
    let ran = run(&profile, &script);

    assert_eq!(
        results(&ran),
        [
            "rename=1",
            "move_file_out=1",
            "move_directory_out=1",
            "swap=1",
            "rename_glob_match=1",
            "hard_link=1",
            "read=1",
            // What the unlink deny costs and what it leaves: the entry's
            // contents can be written, and no name in it can be removed.
            "append=0",
            "create_inside=0",
            "remove_inside=1"
        ],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("hidden"), "{}", ran.stdout);

    // The read deny alone lets each of these through.
    let mut unpinned = open_but_read_only();
    unpinned.write_rules(&modify, None).expect("write rules");
    unpinned.raw(&format!(
        "(deny file-read* (subpath \"{}\"))\n",
        secret.display()
    ));
    let ran = run(
        &unpinned,
        &format!(
            "cd {}/ws; mv sub/secret/inner inner2 && cat inner2/deep; echo moved_out=$?; \
             mv sub/secret sub/renamed && cat sub/renamed/key; echo renamed=$?",
            quoted(&root)
        ),
    );
    assert_eq!(
        results(&ran),
        ["moved_out=0", "renamed=0"],
        "{}",
        ran.stderr
    );
}

/// The profile a caller writes for `modify` and `read`, with its pins.
fn ruled(modify: &[String], read: &[String]) -> Profile {
    let mut profile = open_but_read_only();
    profile.write_rules(modify, None).expect("write rules");
    profile
        .pin_denied_ancestors(read, modify, &[])
        .expect("pins");
    profile.read_denies(read).expect("read denies");
    profile
}

/// A subtree deny with a wildcard before its `/**` covers the path it names
/// as one without a wildcard does: a file there, an empty directory, a full
/// one and a name created later.
#[test]
fn a_subtree_glob_denies_the_path_it_names_and_what_is_beneath_it() {
    if !seatbelt_or_skip("a_subtree_glob_denies_the_path_it_names_and_what_is_beneath_it") {
        return;
    }
    let build = |workspace: &Path| {
        for name in ["file", "empty", "full", "later"] {
            fs::create_dir_all(workspace.join(name)).expect("a holder");
        }
        fs::write(workspace.join("file/.git"), b"hidden\n").expect("a denied file");
        fs::write(workspace.join("file/other"), b"other\n").expect("a file beside it");
        fs::create_dir(workspace.join("empty/.git")).expect("an empty denied directory");
        fs::create_dir(workspace.join("full/.git")).expect("a denied directory");
        fs::write(workspace.join("full/.git/config"), b"hidden\n").expect("a file in it");
        fs::write(workspace.join("file/.gitignore"), b"shown\n").expect("a longer name");
    };

    let (_dir, root) = root();
    build(&root);
    let ws = root.display();
    let modify = rules(&[format!("{ws}/**"), format!("!{ws}/**/.git/**")]);
    let ran = run(
        &ruled(&modify, &[]),
        &format!(
            "cd {}; \
             echo x >> file/.git; echo append=$?; \
             mv file/.git file/moved; echo rename_file=$?; \
             mv -f file/other file/.git; echo replace=$?; \
             rm -f file/.git; echo unlink=$?; \
             mv empty/.git empty/moved; echo rename_empty=$?; \
             rmdir empty/.git; echo rmdir=$?; \
             mv full/.git full/moved; echo rename_full=$?; \
             echo x >> full/.git/config; echo write_beneath=$?; \
             mkdir later/.git; echo create=$?; \
             echo x >> file/.gitignore; echo longer_name=$?",
            quoted(&root)
        ),
    );
    assert_eq!(
        results(&ran),
        [
            "append=1",
            "rename_file=1",
            "replace=1",
            "unlink=1",
            "rename_empty=1",
            "rmdir=1",
            "rename_full=1",
            "write_beneath=1",
            "create=1",
            "longer_name=0"
        ],
        "{}",
        ran.stderr
    );

    let (_dir, root) = self::root();
    build(&root);
    let ws = root.display();
    let ran = run(
        &ruled(
            &rules(&[format!("{ws}/**")]),
            &rules(&[format!("!{ws}/**/.git/**")]),
        ),
        &format!(
            "cd {}; \
             cat file/.git; echo read_file=$?; \
             ls full/.git; echo list=$?; \
             cat full/.git/config; echo read_beneath=$?; \
             mv file/.git file/moved; echo rename_file=$?; \
             mv empty/.git empty/moved; echo rename_empty=$?; \
             cat file/.gitignore; echo longer_name=$?",
            quoted(&root)
        ),
    );
    assert_eq!(
        results(&ran),
        [
            "read_file=1",
            "list=1",
            "read_beneath=1",
            "rename_file=1",
            "rename_empty=1",
            "longer_name=0"
        ],
        "{}",
        ran.stderr
    );
    assert!(
        !ran.stdout.contains("hidden") && !ran.stdout.contains("config"),
        "{}",
        ran.stdout
    );
}

/// The pins written beside a deny leave the deny whole: what is beneath an
/// existing directory that a wildcard component names stays denied.
#[test]
fn a_subtree_glob_whose_last_name_is_a_wildcard_denies_what_is_beneath_it() {
    if !seatbelt_or_skip("a_subtree_glob_whose_last_name_is_a_wildcard_denies_what_is_beneath_it") {
        return;
    }
    for pattern in ["keys-*", "*", "k*"] {
        let (_dir, root) = root();
        let held = root.join("held");
        fs::create_dir_all(held.join("keys-1/deep")).expect("a denied directory");
        fs::write(held.join("keys-1/key"), b"kept\n").expect("a file in it");
        fs::create_dir(root.join("open")).expect("a directory no deny names");
        let modify = rules(&[
            format!("{}/**", root.display()),
            format!("!{}/{pattern}/**", held.display()),
        ]);
        let ran = run(
            &ruled(&modify, &[]),
            &format!(
                "cd {}; \
                 echo x >> held/keys-1/key; echo write=$?; \
                 touch held/keys-1/made; echo create=$?; \
                 touch held/keys-1/deep/made; echo create_deep=$?; \
                 rm -f held/keys-1/key; echo remove=$?; \
                 mv held/keys-1/key open/key; echo move_out=$?; \
                 mv held/keys-1 open/keys; echo rename=$?; \
                 touch open/made; echo beside=$?",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            [
                "write=1",
                "create=1",
                "create_deep=1",
                "remove=1",
                "move_out=1",
                "rename=1",
                "beside=0"
            ],
            "{pattern}: {}",
            ran.stderr
        );

        let ran = run(
            &ruled(
                &rules(&[format!("{}/**", root.display())]),
                &rules(&[format!("!{}/{pattern}/**", held.display())]),
            ),
            &format!(
                "cd {}; \
                 cat held/keys-1/key; echo read=$?; \
                 ls held/keys-1; echo list=$?; \
                 mv held/keys-1/key open/key; echo move_out=$?; \
                 mv held/keys-1 open/keys; echo rename=$?; \
                 rm -f held/keys-1/key; echo remove=$?; \
                 cat open/made; echo beside=$?",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            [
                "read=1",
                "list=1",
                "move_out=1",
                "rename=1",
                "remove=1",
                "beside=0"
            ],
            "{pattern}: {}",
            ran.stderr
        );
    }
}

/// A rule reaches the directory its prefix resolves to and no sibling, also
/// when that directory's own name holds a wildcard character.
#[test]
fn a_rule_resolved_to_a_name_with_a_wildcard_character_reaches_that_directory_only() {
    if !seatbelt_or_skip(
        "a_rule_resolved_to_a_name_with_a_wildcard_character_reaches_that_directory_only",
    ) {
        return;
    }
    let (_dir, root) = root();
    for name in ["a*", "ab"] {
        fs::create_dir(root.join(name)).expect("a directory");
        fs::write(root.join(name).join("key"), b"kept\n").expect("a file in it");
    }
    std::os::unix::fs::symlink(root.join("a*"), root.join("link")).expect("a link");
    let link = root.join("link");
    let script = format!(
        "cd {}; \
         touch 'a*/key'; echo target=$?; \
         touch ab/key; echo sibling=$?; \
         cat 'a*/key'; echo read_target=$?; \
         ls 'a*'; echo list_target=$?; \
         cat ab/key; echo read_sibling=$?",
        quoted(&root)
    );

    let granted = ruled(&rules(&[format!("{}/**", link.display())]), &[]);
    let ran = run(&granted, &script);
    assert_eq!(
        results(&ran)[..2],
        ["target=0", "sibling=1"],
        "{}",
        ran.stderr
    );

    let denied = ruled(
        &rules(&[
            format!("{}/**", root.display()),
            format!("!{}/**", link.display()),
        ]),
        &rules(&[format!("!{}/**", link.display())]),
    );
    let ran = run(&denied, &script);
    assert_eq!(
        results(&ran),
        [
            "target=1",
            "sibling=0",
            "read_target=1",
            "list_target=1",
            "read_sibling=0"
        ],
        "{}",
        ran.stderr
    );
}

#[test]
fn a_write_denied_path_cannot_be_reached_by_moving_what_holds_it() {
    if !seatbelt_or_skip("a_write_denied_path_cannot_be_reached_by_moving_what_holds_it") {
        return;
    }
    let (_dir, root) = root();
    let workspace = root.join("ws");
    fs::create_dir_all(workspace.join("repo/.git")).expect("the denied directory");
    fs::write(workspace.join("repo/.git/config"), b"kept\n").expect("a file in it");
    fs::create_dir_all(workspace.join("pkg/app")).expect("a directory holding a glob match");
    fs::write(workspace.join("pkg/app/.env"), b"kept\n").expect("the match");
    let modify = rules(&[
        format!("{}/**", workspace.display()),
        format!("!{}/repo/.git/**", workspace.display()),
        format!("!{}/**/.env", workspace.display()),
    ]);
    let script = format!(
        "cd {}; \
         echo changed > ws/repo/.git/config; echo write=$?; \
         mv ws/repo ws/aside; echo move_holder=$?; \
         mv ws/repo/.git ws/repo/git; echo move_denied=$?; \
         mv ws/pkg/app ws/pkg/aside; echo move_glob_holder=$?; \
         mv ws/pkg ws/aside; echo move_glob_ancestor=$?; \
         echo changed > ws/pkg/app/.env; echo write_glob=$?; \
         touch ws/repo/made ws/pkg/app/made; echo write_beside=$?",
        quoted(&root)
    );

    let mut profile = open_but_read_only();
    profile.write_rules(&modify, None).expect("write rules");
    profile
        .pin_denied_ancestors(&[], &modify, &[])
        .expect("pins");
    let ran = run(&profile, &script);

    assert_eq!(
        results(&ran),
        [
            "write=1",
            "move_holder=1",
            "move_denied=1",
            "move_glob_holder=1",
            "move_glob_ancestor=1",
            "write_glob=1",
            "write_beside=0"
        ],
        "{}",
        ran.stderr
    );
    assert_eq!(
        fs::read(workspace.join("repo/.git/config")).expect("the denied file"),
        b"kept\n"
    );

    // Without the pins the holder moves, and the denied path is writable
    // under its new name.
    let mut unpinned = open_but_read_only();
    unpinned.write_rules(&modify, None).expect("write rules");
    let ran = run(
        &unpinned,
        &format!(
            "cd {}; mv ws/repo ws/aside && echo changed > ws/aside/.git/config; echo escaped=$?",
            quoted(&root)
        ),
    );
    assert_eq!(results(&ran), ["escaped=0"], "{}", ran.stderr);
}

/// A profile is text, and a path is written into it between double quotes.
/// Each name here holds a character that could end or change a clause if
/// it were written unescaped; the deny on it must hold and reach nothing
/// beside it.
#[test]
fn a_path_with_quotes_backslashes_and_newlines_is_denied_as_itself() {
    if !seatbelt_or_skip("a_path_with_quotes_backslashes_and_newlines_is_denied_as_itself") {
        return;
    }
    let names = [
        "quo\"te",
        "back\\slash",
        "trailing\\",
        "new\nline",
        "tab\there",
        "paren) (allow default",
        "semi;colon #hash",
        "quo\")(allow default)(deny default (subpath \"",
    ];
    for name in names {
        let (_dir, root) = root();
        let denied = root.join(name);
        fs::create_dir(&denied).expect("the denied directory");
        fs::write(denied.join("key"), b"hidden\n").expect("a file in it");
        fs::write(denied.join("key.pem"), b"hidden\n").expect("a file a glob denies");
        fs::write(denied.join("masked"), b"hidden\n").expect("a masked file");
        fs::write(denied.join("open"), b"shown\n").expect("a file no clause names");
        let subtree = [format!("!{}/**", denied.display())];
        let glob = [format!("!{}/*.pem", denied.display())];
        let read = |profile: &Profile, file: &str| {
            let mut command = profile
                .confine("/bin/cat", [denied.join(file)])
                .expect("the trusted wrapper");
            command.env("PATH", "/usr/bin:/bin");
            let outcome = Run::new(command, Duration::from_secs(30))
                .stdout(Cap::truncate(64 << 10))
                .stderr(Cap::truncate(64 << 10))
                .run()
                .expect("start sandbox-exec");
            assert!(
                matches!(outcome.end, End::Exited(_)),
                "{name:?}: {:?}",
                outcome.end
            );
            format!(
                "{}{}",
                String::from_utf8_lossy(&outcome.stdout.bytes),
                String::from_utf8_lossy(&outcome.stderr.bytes)
            )
        };

        let mut whole = open_but_read_only();
        whole.read_denies(&subtree).expect("a subtree deny");
        let mut narrow = open_but_read_only();
        narrow.read_denies(&glob).expect("a glob deny");
        narrow.mask_files(&[denied.join("masked")]).expect("a mask");

        let refused = "Operation not permitted";
        assert!(read(&whole, "key").contains(refused), "{name:?}: subpath");
        assert!(
            read(&narrow, "key.pem").contains(refused),
            "{name:?}: regex"
        );
        assert!(
            read(&narrow, "masked").contains(refused),
            "{name:?}: literal"
        );
        assert_eq!(read(&narrow, "open"), "shown\n", "{name:?}: beside them");
    }
}

/// A rule cannot spell a `*` or a `?` that is part of a name: there they
/// are wildcards. A path given as a path is written as itself.
#[test]
fn a_masked_path_with_wildcard_characters_is_that_one_path() {
    if !seatbelt_or_skip("a_masked_path_with_wildcard_characters_is_that_one_path") {
        return;
    }
    let (_dir, root) = root();
    fs::create_dir(root.join("a*b?")).expect("the masked directory");
    fs::create_dir(root.join("aXbY")).expect("a name the wildcards would match");
    fs::write(root.join("a*b?/key"), b"hidden\n").expect("a file in the masked directory");
    fs::write(root.join("aXbY/key"), b"shown\n").expect("a file beside it");
    let mut profile = open_but_read_only();
    profile
        .mask_subpaths(&[root.join("a*b?")])
        .expect("a tree mask");

    let ran = run(
        &profile,
        &format!(
            "cd {}; cat 'a*b?/key'; echo masked=$?; cat aXbY/key; echo beside=$?",
            quoted(&root)
        ),
    );

    assert_eq!(results(&ran), ["masked=1", "beside=0"], "{}", ran.stderr);
}

/// A caller that writes its own regex clause escapes a name with
/// `regex_escape`. A `*` and a `?` in the name are then that character,
/// not a quantifier that would miss the name and deny another.
#[test]
fn a_name_escaped_for_a_callers_regex_is_that_one_name() {
    if !seatbelt_or_skip("a_name_escaped_for_a_callers_regex_is_that_one_name") {
        return;
    }
    let (_dir, root) = root();
    for name in ["a*b?c", "aaaaabc", "ac"] {
        fs::create_dir(root.join(name)).expect("a directory");
        fs::write(root.join(name).join("key"), b"content\n").expect("a file in it");
    }
    let named = root.join("a*b?c");
    let mut profile = open_but_read_only();
    profile.raw(&format!(
        "(deny file-read* (regex \"^{}/\"))\n",
        escape(&regex_escape(named.to_str().expect("a UTF-8 root")))
    ));

    let ran = run(
        &profile,
        &format!(
            "cd {}; cat 'a*b?c/key'; echo named=$?; cat aaaaabc/key; echo repeated=$?; \
             cat ac/key; echo omitted=$?",
            quoted(&root)
        ),
    );

    assert_eq!(
        results(&ran),
        ["named=1", "repeated=0", "omitted=0"],
        "{}",
        ran.stderr
    );
}

/// A program whose name starts with `-` is run as a program. Without the
/// separator `sandbox-exec` would read it as one of its own options and
/// run the first argument instead.
#[test]
fn a_program_name_that_starts_with_a_dash_is_not_an_option() {
    if !seatbelt_or_skip("a_program_name_that_starts_with_a_dash_is_not_an_option") {
        return;
    }
    let profile = open_but_read_only();
    let command = profile
        .confine("-Dkey=value", ["/bin/echo", "ran"])
        .expect("the trusted wrapper");

    let outcome = Run::new(command, Duration::from_secs(30))
        .stdout(Cap::truncate(64 << 10))
        .stderr(Cap::truncate(64 << 10))
        .run()
        .expect("start sandbox-exec");

    let stderr = String::from_utf8_lossy(&outcome.stderr.bytes).into_owned();
    assert_eq!(
        String::from_utf8_lossy(&outcome.stdout.bytes),
        "",
        "{stderr}"
    );
    assert!(
        matches!(outcome.end, End::Exited(status) if !status.success()),
        "{:?}",
        outcome.end
    );
    assert!(stderr.contains("-Dkey=value"), "{stderr}");
}

#[test]
fn a_mask_hides_a_tree_and_a_file_from_reads_and_writes() {
    if !seatbelt_or_skip("a_mask_hides_a_tree_and_a_file_from_reads_and_writes") {
        return;
    }
    let (_dir, root) = root();
    fs::create_dir_all(root.join("ws/hidden")).expect("the masked tree");
    fs::write(root.join("ws/hidden/a"), b"hidden\n").expect("a file in it");
    fs::write(root.join("ws/token"), b"hidden\n").expect("the masked file");
    fs::write(root.join("ws/shown"), b"shown\n").expect("a file beside them");
    let mut profile = open_but_read_only();
    profile
        .write_rules(&rules(&[format!("{}/ws/**", root.display())]), None)
        .expect("write rules");
    profile
        .mask_subpaths(&[root.join("ws/hidden")])
        .expect("a tree mask");
    profile
        .mask_files(&[root.join("ws/token"), root.join("ws/later")])
        .expect("file masks");

    let ran = run(
        &profile,
        &format!(
            "cd {}/ws; cat hidden/a; echo tree_read=$?; ls hidden; echo tree_list=$?; \
             touch hidden/b; echo tree_write=$?; cat token; echo file_read=$?; \
             echo x > token; echo file_write=$?; echo x > later; echo absent_file=$?; \
             cat shown; echo beside=$?",
            quoted(&root)
        ),
    );

    assert_eq!(
        results(&ran),
        [
            "tree_read=1",
            "tree_list=1",
            "tree_write=1",
            "file_read=1",
            "file_write=1",
            "absent_file=1",
            "beside=0"
        ],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("hidden"), "{}", ran.stdout);
}

#[test]
fn a_read_boundary_opens_only_what_it_names_inside_a_denied_tree() {
    if !seatbelt_or_skip("a_read_boundary_opens_only_what_it_names_inside_a_denied_tree") {
        return;
    }
    let (_dir, root) = root();
    let state = root.join("state");
    fs::create_dir_all(state.join("plugins/mine")).expect("the readable tree");
    fs::create_dir_all(state.join("plugins/theirs")).expect("its sibling");
    fs::create_dir_all(state.join("sessions")).expect("a directory holding the readable file");
    fs::write(state.join("plugins/mine/data"), b"mine\n").expect("readable");
    fs::write(state.join("plugins/theirs/data"), b"hidden\n").expect("denied");
    fs::write(state.join("sessions/one"), b"one\n").expect("readable");
    fs::write(state.join("sessions/two"), b"hidden\n").expect("denied");
    let mut profile = open_but_read_only();
    profile
        .read_boundary(ReadBoundary {
            denied_subpaths: std::slice::from_ref(&state),
            readable_subpaths: &[state.join("plugins/mine")],
            readable_files: &[state.join("sessions/one")],
        })
        .expect("a read boundary");

    let ran = run(
        &profile,
        &format!(
            "s={}; cat \"$s/plugins/mine/data\"; echo tree=$?; cat \"$s/sessions/one\"; \
             echo file=$?; cat \"$s/plugins/theirs/data\"; echo sibling_tree=$?; \
             cat \"$s/sessions/two\"; echo sibling_file=$?; ls \"$s/sessions\"; echo list=$?",
            quoted(&state)
        ),
    );

    assert_eq!(
        results(&ran),
        [
            "tree=0",
            "file=0",
            "sibling_tree=1",
            "sibling_file=1",
            "list=1"
        ],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("hidden"), "{}", ran.stdout);
}

/// Where a write allow covers a read boundary's denied tree, nothing in it
/// can be moved to a name that is readable. The readable tree inside it is
/// left free: it is readable under any name.
#[test]
fn a_read_boundary_holds_what_it_denies_where_writes_are_allowed() {
    if !seatbelt_or_skip("a_read_boundary_holds_what_it_denies_where_writes_are_allowed") {
        return;
    }
    let tree = || {
        let (dir, root) = root();
        let state = root.join("state");
        fs::create_dir_all(state.join("plugins/mine")).expect("the readable tree");
        fs::create_dir_all(state.join("plugins/theirs")).expect("its sibling");
        fs::create_dir_all(state.join("sessions")).expect("a directory of files");
        fs::write(state.join("plugins/mine/data"), b"mine\n").expect("readable");
        fs::write(state.join("plugins/theirs/data"), b"hidden\n").expect("denied");
        fs::write(state.join("sessions/one"), b"one\n").expect("readable");
        fs::write(state.join("sessions/two"), b"hidden\n").expect("denied");
        (dir, root, state)
    };
    let writable = |root: &Path| {
        let mut profile = open_but_read_only();
        profile.raw(&format!(
            "(allow file-write* (subpath \"{}\"))\n",
            escape(root.to_str().expect("a UTF-8 root"))
        ));
        profile
    };
    let script = |root: &Path, state: &Path| {
        format!(
            "r={}; s={}; mv \"$s/plugins/theirs\" \"$r/out\"; echo move_tree=$?; \
             mv \"$s/sessions/two\" \"$r/two\"; echo move_file=$?; \
             mv \"$s/sessions\" \"$s/renamed\"; echo rename=$?; \
             mv \"$s\" \"$r/state2\"; echo move_root=$?; \
             cat \"$r/out/data\" \"$r/two\" \"$r/state2/sessions/two\"; echo read=$?; \
             mv \"$s/plugins/mine/data\" \"$s/plugins/mine/moved\"; echo own_rename=$?; \
             rm \"$s/plugins/mine/moved\"; echo own_remove=$?; \
             echo new > \"$s/plugins/mine/new\"; echo own_create=$?; \
             echo more >> \"$s/sessions/two\"; echo append=$?",
            quoted(root),
            quoted(state)
        )
    };

    let (_dir, root, state) = tree();
    let mut profile = writable(&root);
    profile
        .read_boundary(ReadBoundary {
            denied_subpaths: std::slice::from_ref(&state),
            readable_subpaths: &[state.join("plugins/mine")],
            readable_files: &[state.join("sessions/one")],
        })
        .expect("a read boundary");
    let ran = run(&profile, &script(&root, &state));

    assert_eq!(
        results(&ran),
        [
            "move_tree=1",
            "move_file=1",
            "rename=1",
            "move_root=1",
            "read=1",
            "own_rename=0",
            "own_remove=0",
            "own_create=0",
            "append=0"
        ],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("hidden"), "{}", ran.stdout);
    assert!(state.join("plugins/theirs/data").exists());

    // The same tree under the read deny alone: the entry moves out and is
    // read, which is what the second deny is for.
    let (_dir, root, state) = tree();
    let mut bare = writable(&root);
    bare.raw(&format!(
        "(deny file-read* (subpath \"{}\"))\n",
        escape(state.to_str().expect("a UTF-8 root"))
    ));
    let ran = run(
        &bare,
        &format!(
            "mv {}/plugins/theirs {}/out; echo move_tree=$?; cat {}/out/data; echo read=$?",
            quoted(&state),
            quoted(&root),
            quoted(&root)
        ),
    );
    assert_eq!(results(&ran), ["move_tree=0", "read=0"], "{}", ran.stderr);
}

#[test]
fn the_network_clause_refuses_all_or_all_but_loopback() {
    if !seatbelt_or_skip("the_network_clause_refuses_all_or_all_but_loopback") {
        return;
    }
    let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback listener");
    let port = listener.local_addr().expect("its address").port();
    let script = format!("/usr/bin/nc -z -w 5 127.0.0.1 {port}; echo connect=$?");
    let connect = |network| {
        let mut profile = open_but_read_only();
        if let Some(network) = network {
            profile.network(network);
        }
        let ran = run(&profile, &script);
        results(&ran).join(",")
    };

    assert_eq!(connect(None), "connect=0");
    assert_eq!(connect(Some(Network::Loopback)), "connect=0");
    assert_eq!(connect(Some(Network::None)), "connect=1");

    // A masked directory whose name holds a newline: the socket deny that
    // loopback repeats is a whole clause, so the profile still applies.
    let (_dir, root) = root();
    let masked = root.join("new\nline");
    fs::create_dir(&masked).expect("the masked directory");
    let mut profile = open_but_read_only();
    profile.mask_subpaths(&[masked]).expect("a mask");
    profile.network(Network::Loopback);
    let ran = run(&profile, &script);
    assert_eq!(results(&ran), ["connect=0"], "{}", ran.stderr);
}

/// The deny-default start, with nothing but what the test adds: programs
/// to run and one file to read.
#[test]
fn deny_default_allows_only_what_the_caller_adds() {
    if !seatbelt_or_skip("deny_default_allows_only_what_the_caller_adds") {
        return;
    }
    let (_dir, root) = root();
    fs::write(root.join("granted"), b"shown\n").expect("the granted file");
    fs::write(root.join("other"), b"hidden\n").expect("a file with no grant");
    let mut profile = Profile::deny_default();
    profile.raw(&format!(
        "(allow file-read* {RUNTIME} (literal \"{}\"))\n(allow process-exec {RUNTIME})\n\
         (allow file-write-data (literal \"/dev/null\"))\n",
        root.join("granted").display()
    ));
    profile.network(Network::None);

    let ran = run(
        &profile,
        &format!(
            "r={}; cat \"$r/granted\"; echo granted=$?; cat \"$r/other\"; echo other=$?; \
             ls \"$r\"; echo list=$?; touch \"$r/made\"; echo write=$?",
            quoted(&root)
        ),
    );

    assert_eq!(
        results(&ran),
        ["granted=0", "other=1", "list=1", "write=1"],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("hidden") && !root.join("made").exists());
}

#[test]
fn the_child_sees_only_the_environment_the_caller_sets() {
    if !seatbelt_or_skip("the_child_sees_only_the_environment_the_caller_sets") {
        return;
    }
    let profile = open_but_read_only();
    let mut command = profile
        .confine("/usr/bin/env", [""; 0])
        .expect("the trusted wrapper");
    command.env("CW_SANDBOX_GIVEN", "yes");

    let outcome = Run::new(command, Duration::from_secs(30))
        .stdout(Cap::truncate(64 << 10))
        .run()
        .expect("start sandbox-exec");

    let seen = String::from_utf8_lossy(&outcome.stdout.bytes).into_owned();
    assert!(matches!(outcome.end, End::Exited(status) if status.success()));
    assert_eq!(
        seen.lines()
            .filter(|line| !line.starts_with("__CF_USER_TEXT_ENCODING="))
            .collect::<Vec<_>>(),
        ["CW_SANDBOX_GIVEN=yes"],
        "nothing of this process's environment reaches the child"
    );
}

/// A profile the kernel will not take ends the wrapper before the program:
/// there is no run without the sandbox.
#[test]
fn a_profile_that_cannot_be_applied_runs_nothing() {
    if !seatbelt_or_skip("a_profile_that_cannot_be_applied_runs_nothing") {
        return;
    }
    let (_dir, root) = root();
    let marker = root.join("ran");
    let mut profile = Profile::empty();
    profile.raw("(version 1)\n(allow default)\n(this is not a clause)\n");

    let ran = run(&profile, &format!("touch {}", quoted(&marker)));

    assert_ne!(ran.status, Some(0), "{}", ran.stderr);
    assert!(!marker.exists(), "the program ran without its profile");
}

/// The two starts a profile has: the crate's deny-default one, with programs
/// to run and `root` to read, and one that allows everything but writes.
fn starts(root: &Path) -> [(&'static str, Profile); 2] {
    let mut strict = Profile::deny_default();
    strict.raw(&format!(
        "(allow file-read* {RUNTIME} (subpath \"{}\"))\n(allow process-exec {RUNTIME})\n\
         (allow file-write-data (literal \"/dev/null\"))\n",
        escape(root.to_str().expect("a UTF-8 root"))
    ));
    [("deny default", strict), ("open", open_but_read_only())]
}

#[test]
fn a_masked_path_can_be_neither_read_nor_looked_at() {
    if !seatbelt_or_skip("a_masked_path_can_be_neither_read_nor_looked_at") {
        return;
    }
    let (_dir, root) = root();
    fs::create_dir(root.join("tree")).expect("the masked tree");
    fs::write(root.join("tree/a"), b"hidden\n").expect("a file in it");
    fs::write(root.join("token"), b"hidden\n").expect("the masked file");
    fs::write(root.join("shown"), b"shown\n").expect("a file beside them");
    for (start, mut profile) in starts(&root) {
        profile.mask_subpaths(&[root.join("tree")]).expect("a mask");
        profile.mask_files(&[root.join("token")]).expect("a mask");
        let ran = run(
            &profile,
            &format!(
                "{LOOKS} cd {}; look tree tree; look in_tree tree/a; read_it read_tree tree/a; \
                 look file token; read_it read_file token; look beside shown; \
                 read_it read_beside shown",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            [
                "tree=1",
                "in_tree=1",
                "read_tree=1",
                "file=1",
                "read_file=1",
                "beside=0",
                "read_beside=0"
            ],
            "{start}: {}",
            ran.stderr
        );
    }
}

#[test]
fn a_read_denied_path_can_be_neither_read_nor_looked_at() {
    if !seatbelt_or_skip("a_read_denied_path_can_be_neither_read_nor_looked_at") {
        return;
    }
    let (_dir, root) = root();
    fs::create_dir(root.join("tree")).expect("the denied tree");
    fs::write(root.join("tree/a"), b"hidden\n").expect("a file in it");
    fs::write(root.join("exact"), b"hidden\n").expect("the denied file");
    fs::write(root.join("one.env"), b"hidden\n").expect("a file a glob denies");
    fs::write(root.join("shown"), b"shown\n").expect("a file beside them");
    let read = rules(&[
        format!("!{}/exact", root.display()),
        format!("!{}/tree/**", root.display()),
        format!("!{}/*.env", root.display()),
    ]);
    for (start, mut profile) in starts(&root) {
        profile.read_denies(&read).expect("read denies");
        let ran = run(
            &profile,
            &format!(
                "{LOOKS} cd {}; look exact exact; read_it read_exact exact; look tree tree; \
                 look in_tree tree/a; read_it read_tree tree/a; look glob one.env; \
                 read_it read_glob one.env; look beside shown; read_it read_beside shown",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            [
                "exact=1",
                "read_exact=1",
                "tree=1",
                "in_tree=1",
                "read_tree=1",
                "glob=1",
                "read_glob=1",
                "beside=0",
                "read_beside=0"
            ],
            "{start}: {}",
            ran.stderr
        );
    }
}

/// A read deny placed after a caller's re-allow outranks it, also when the
/// re-allow names the operation.
#[test]
fn a_read_deny_outranks_an_earlier_reallow_that_names_the_metadata() {
    if !seatbelt_or_skip("a_read_deny_outranks_an_earlier_reallow_that_names_the_metadata") {
        return;
    }
    let (_dir, root) = root();
    fs::write(root.join("exact"), b"hidden\n").expect("the denied file");
    let read = rules(&[format!("!{}/exact", root.display())]);
    for (start, mut profile) in starts(&root) {
        profile.raw(&format!(
            "(allow file-read* file-read-metadata (literal \"{}/exact\"))\n",
            root.display()
        ));
        profile.read_denies(&read).expect("read denies");
        let ran = run(
            &profile,
            &format!(
                "{LOOKS} cd {}; look exact exact; read_it read_exact exact",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            ["exact=1", "read_exact=1"],
            "{start}: {}",
            ran.stderr
        );
    }
}

/// A caller's re-allow placed after a read deny opens what it names again:
/// both the general operation and the metadata.
#[test]
fn a_reallow_after_a_read_deny_that_names_the_metadata_opens_the_path_again() {
    if !seatbelt_or_skip("a_reallow_after_a_read_deny_that_names_the_metadata_opens_the_path_again")
    {
        return;
    }
    let (_dir, root) = root();
    fs::create_dir(root.join("tree")).expect("the denied tree");
    fs::write(root.join("tree/open"), b"shown\n").expect("the file opened again");
    fs::write(root.join("tree/shut"), b"hidden\n").expect("the file beside it");
    let read = rules(&[format!("!{}/tree/**", root.display())]);
    for (start, mut profile) in starts(&root) {
        profile.read_denies(&read).expect("read denies");
        profile.raw(&format!(
            "(allow file-read* file-read-metadata (literal \"{}/tree/open\"))\n",
            root.display()
        ));
        let ran = run(
            &profile,
            &format!(
                "{LOOKS} cd {}; look open tree/open; read_it read_open tree/open; \
                 look shut tree/shut; read_it read_shut tree/shut",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            ["open=0", "read_open=0", "shut=1", "read_shut=1"],
            "{start}: {}",
            ran.stderr
        );
    }
}

/// The same for removing: a read deny also denies `file-write-unlink`, so a
/// re-allow placed after it names that operation, beside the metadata that a
/// tool looks at first.
#[test]
fn a_write_reallow_after_a_read_deny_that_names_the_unlink_can_remove() {
    if !seatbelt_or_skip("a_write_reallow_after_a_read_deny_that_names_the_unlink_can_remove") {
        return;
    }
    let (_dir, root) = root();
    fs::create_dir(root.join("tree")).expect("the denied tree");
    let read = rules(&[format!("!{}/tree/**", root.display())]);
    for (start, mut profile) in starts(&root) {
        fs::write(root.join("tree/open"), b"ours\n").expect("the file opened again");
        fs::write(root.join("tree/shut"), b"ours\n").expect("the file beside it");
        profile.read_denies(&read).expect("read denies");
        profile.raw(&format!(
            "(allow file-read* file-read-metadata file-write* file-write-unlink \
             (literal \"{}/tree/open\"))\n",
            root.display()
        ));
        let ran = run(
            &profile,
            &format!(
                "cd {}; unlink tree/open; echo open=$?; unlink tree/shut; echo shut=$?",
                quoted(&root)
            ),
        );
        assert_eq!(
            results(&ran),
            ["open=0", "shut=1"],
            "{start}: {}",
            ran.stderr
        );
        assert!(!root.join("tree/open").exists() && root.join("tree/shut").exists());
    }
}

/// What a read boundary re-allows can be resolved, looked at and read; a
/// directory on the way to it can be looked at and not listed; what is
/// beside it can be neither read nor looked at.
#[test]
fn a_read_boundary_hides_everything_beside_what_it_opens() {
    if !seatbelt_or_skip("a_read_boundary_hides_everything_beside_what_it_opens") {
        return;
    }
    let (_dir, root) = root();
    let state = root.join("state");
    fs::create_dir_all(state.join("plugins/mine/deep")).expect("the readable tree");
    fs::create_dir_all(state.join("plugins/theirs")).expect("its sibling");
    fs::create_dir_all(state.join("sessions")).expect("a directory of files");
    fs::write(state.join("plugins/mine/deep/data"), b"mine\n").expect("readable");
    fs::write(state.join("plugins/theirs/data"), b"hidden\n").expect("denied");
    fs::write(state.join("sessions/one"), b"one\n").expect("readable");
    fs::write(state.join("sessions/two"), b"hidden\n").expect("denied");
    for (start, mut profile) in starts(&root) {
        profile
            .read_boundary(ReadBoundary {
                denied_subpaths: std::slice::from_ref(&state),
                readable_subpaths: &[state.join("plugins/mine")],
                readable_files: &[state.join("sessions/one")],
            })
            .expect("a read boundary");
        let ran = run(
            &profile,
            &format!(
                "{LOOKS} s={}; look tree \"$s/plugins/mine\"; list list_tree \"$s/plugins/mine\"; \
                 look in_tree \"$s/plugins/mine/deep/data\"; \
                 read_it read_tree \"$s/plugins/mine/deep/data\"; \
                 /bin/realpath \"$s/plugins/mine/deep/data\" >/dev/null; echo resolve=$?; \
                 look file \"$s/sessions/one\"; read_it read_file \"$s/sessions/one\"; \
                 look on_the_way \"$s/sessions\"; list list_on_the_way \"$s/sessions\"; \
                 look sibling_tree \"$s/plugins/theirs\"; \
                 look in_sibling \"$s/plugins/theirs/data\"; \
                 look sibling_file \"$s/sessions/two\"; \
                 read_it read_sibling \"$s/sessions/two\"",
                quoted(&state)
            ),
        );
        assert_eq!(
            results(&ran),
            [
                "tree=0",
                "list_tree=0",
                "in_tree=0",
                "read_tree=0",
                "resolve=0",
                "file=0",
                "read_file=0",
                "on_the_way=0",
                "list_on_the_way=1",
                "sibling_tree=1",
                "in_sibling=1",
                "sibling_file=1",
                "read_sibling=1"
            ],
            "{start}: {}",
            ran.stderr
        );
    }
}
