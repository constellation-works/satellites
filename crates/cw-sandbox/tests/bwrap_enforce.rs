//! What the kernel does to a child under a Bubblewrap plan.
//!
//! Every test here starts a real child through `bwrap` and asserts on what
//! it could and could not do. A host where the probe does not answer
//! `Applied`, one with no Bubblewrap or one that refuses the user
//! namespace, skips them with a `SKIP:` line; the Linux CI job sets
//! `CW_SANDBOX_REQUIRE_BWRAP=1`, which turns that skip into a failure.

#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "enforcement fixture: builds the trees a confined child is pointed at, reads back \
              what it left, and reads the one switch that makes a skip a failure"
)]
#![expect(
    clippy::disallowed_types,
    reason = "enforcement fixture: opens a directory to hand its descriptor to the plan"
)]

use cw_sandbox::Error;
use cw_sandbox::bwrap::{
    Authority, Mask, Mounts, Network, Plan, Probe, Rules, Unmountable, Wrapper, probe, probe_as,
};
use cw_sandbox::fd::Inherited;
use cw_supervise::{Cap, End, Run};
use std::fs;
use std::io::{self, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// Set to `1` in CI so a host that cannot run Bubblewrap fails these tests
/// instead of skipping them.
const REQUIRE: &str = "CW_SANDBOX_REQUIRE_BWRAP";

/// Shell helpers every script starts with: `try NAME COMMAND...` prints
/// `NAME=0` or `NAME=1` for whether the command succeeded, and `put FILE`
/// writes one byte to a file.
const PRELUDE: &str = r#"
try() { name=$1; shift; if "$@" >/dev/null 2>&1; then echo "$name=0"; else echo "$name=1"; fi; }
put() { sh -c 'printf x > "$1"' sh "$1"; }
"#;

/// The interfaces a process sees, counted from `/proc/net/dev`.
const LINKS: &str = r#"echo "links=$(grep -c : /proc/net/dev)""#;

/// What a confined child did: its exit status and both streams.
struct Ran {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

/// The wrapper to run, when Bubblewrap can confine a child here. Prints
/// why not.
fn wrapper_or_skip(test: &str) -> Option<Wrapper> {
    let found = probe(None);
    if let Some(wrapper) = found.wrapper() {
        return Some(wrapper.clone());
    }
    let required = std::env::var_os(REQUIRE).is_some_and(|value| value == "1");
    assert!(
        !required,
        "{REQUIRE}=1 and Bubblewrap cannot confine a child: {found:?}"
    );
    writeln!(io::stderr(), "SKIP: {test}: {found:?}").expect("report the skip");
    None
}

/// A temporary root outside `/tmp`, which a plan's private `/tmp` hides,
/// as the kernel names it.
fn root() -> (tempfile::TempDir, PathBuf) {
    resolved(tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("temporary root"))
}

/// A temporary root under the host's `/tmp`.
fn scratch_root() -> (tempfile::TempDir, PathBuf) {
    resolved(tempfile::tempdir_in("/tmp").expect("temporary root under /tmp"))
}

fn resolved(dir: tempfile::TempDir) -> (tempfile::TempDir, PathBuf) {
    let physical = dir.path().canonicalize().expect("resolve the root");
    (dir, physical)
}

fn subtree(path: &Path) -> String {
    format!("{}/**", path.display())
}

fn exact(path: &Path) -> String {
    path.display().to_string()
}

fn deny(rule: &str) -> String {
    format!("!{rule}")
}

/// Mount `rules` onto `plan`, with nothing left unmounted.
fn mount_all(plan: &mut Plan, rules: &Rules<'_>) {
    let unmounted = plan
        .rules(rules, Unmountable::Refuse)
        .expect("mount the rules");
    assert!(unmounted.grants.is_empty(), "{unmounted:?}");
    assert!(unmounted.denies.is_empty(), "{unmounted:?}");
}

/// The host read-only, with the rule clause applied.
fn host_with_rules(wrapper: Wrapper, modify: &[String]) -> Plan {
    let rules = Rules::expand(modify, None).expect("expand the rules");
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    mount_all(&mut plan, &rules);
    plan
}

/// Run `command` to its end.
fn finish(mut command: Command) -> Ran {
    command.current_dir("/");
    let outcome = Run::new(command, Duration::from_secs(30))
        .stdout(Cap::truncate(64 << 10))
        .stderr(Cap::truncate(64 << 10))
        .run()
        .expect("start bwrap");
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

/// Run `script` with `/bin/sh` under `plan`, with `paths` in its
/// environment.
fn run(plan: &Plan, script: &str, paths: &[(&str, &Path)]) -> Ran {
    let mut command = plan
        .confine("/bin/sh", ["-c", &format!("{PRELUDE}{script}")])
        .expect("the trusted wrapper");
    command.env("PATH", "/usr/bin:/bin");
    for (name, path) in paths {
        command.env(name, path);
    }
    finish(command)
}

/// The lines a script printed as `name=value` pairs.
fn results(ran: &Ran) -> Vec<&str> {
    ran.stdout
        .lines()
        .filter(|line| line.contains('='))
        .collect()
}

/// Whether the options hold `window` in a row.
fn has(plan: &Plan, window: &[&str]) -> bool {
    plan.args().windows(window.len()).any(|args| args == window)
}

#[test]
fn the_probe_finds_a_wrapper_that_confines_a_child() {
    if wrapper_or_skip("the_probe_finds_a_wrapper_that_confines_a_child").is_none() {
        return;
    }
    let found = probe(None);
    let Probe::Applied { wrapper, version } = &found else {
        panic!("the probe answered twice differently: {found:?}");
    };

    assert_eq!(*wrapper, Wrapper::Host);
    assert_eq!(wrapper.path(), Path::new("/usr/bin/bwrap"));
    let version = version.as_deref().expect("a version");
    assert!(
        version.starts_with(|first: char| first.is_ascii_digit()),
        "{version}"
    );

    // A caller that is not root cannot become another user, and the answer
    // is then not a yes for its own.
    let identity = fs::metadata("/proc/self").expect("inspect this process");
    if identity.uid() != 0 {
        let dropped = probe_as(None, identity.uid(), identity.gid());
        assert!(matches!(dropped, Probe::Failed { .. }), "{dropped:?}");
    }
}

/// Bubblewrap sets `PWD` to the directory it starts the program in. The
/// rest is what the caller put on the command.
#[test]
fn a_child_gets_the_environment_it_is_given_and_its_working_directory() {
    let Some(wrapper) =
        wrapper_or_skip("a_child_gets_the_environment_it_is_given_and_its_working_directory")
    else {
        return;
    };
    let plan = Plan::host_readonly(wrapper).expect("the host view");
    let mut command = plan
        .confine("/usr/bin/env", std::iter::empty::<&str>())
        .expect("the trusted wrapper");
    command.env("ONLY", "1");

    let ran = finish(command);

    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    let mut variables: Vec<&str> = ran.stdout.lines().collect();
    variables.sort_unstable();
    assert_eq!(variables, ["ONLY=1", "PWD=/"]);
}

#[test]
fn the_host_is_read_only_and_tmp_is_private() {
    let Some(wrapper) = wrapper_or_skip("the_host_is_read_only_and_tmp_is_private") else {
        return;
    };
    let (_dir, root) = root();
    fs::write(root.join("file"), b"content\n").expect("a host file");
    let marker = tempfile::NamedTempFile::new_in("/tmp").expect("a file in the host's /tmp");
    let private = PathBuf::from(format!("/tmp/cw-sandbox-private-{}", std::process::id()));
    let plan = Plan::host_readonly(wrapper).expect("the host view");

    let ran = run(
        &plan,
        r#"
try system touch /usr/cw-sandbox-probe
try outside put "$OUTSIDE/new"
try read cat "$OUTSIDE/file"
try marker test -e "$MARKER"
try private put "$PRIVATE"
"#,
        &[
            ("OUTSIDE", &root),
            ("MARKER", marker.path()),
            ("PRIVATE", &private),
        ],
    );

    assert_eq!(
        results(&ran),
        ["system=1", "outside=1", "read=0", "marker=1", "private=0"],
        "{}",
        ran.stderr
    );
    assert!(!root.join("new").exists());
    assert!(!private.exists(), "the child's /tmp is not the host's");
}

#[test]
fn writes_follow_the_rules_in_order() {
    let Some(wrapper) = wrapper_or_skip("writes_follow_the_rules_in_order") else {
        return;
    };
    let (_dir, root) = root();
    let (workspace, outside) = (root.join("workspace"), root.join("outside"));
    let state = workspace.join(".state");
    fs::create_dir_all(state.join("tmp")).expect("the re-allowed directory");
    fs::create_dir_all(&outside).expect("the outside directory");
    fs::write(state.join("existing"), b"before").expect("a denied file");
    let plan = host_with_rules(
        wrapper,
        &[
            subtree(&workspace),
            deny(&subtree(&state)),
            subtree(&state.join("tmp")),
        ],
    );

    let ran = run(
        &plan,
        r#"
try allowed put "$WORKSPACE/allowed"
try reallowed put "$STATE/tmp/log"
try outside put "$OUTSIDE/new"
try denied put "$STATE/new"
try existing put "$STATE/existing"
try nested mkdir "$STATE/nested"
try moved mv "$STATE" "$WORKSPACE/moved"
"#,
        &[
            ("WORKSPACE", &workspace),
            ("STATE", &state),
            ("OUTSIDE", &outside),
        ],
    );

    assert_eq!(
        results(&ran),
        [
            "allowed=0",
            "reallowed=0",
            "outside=1",
            "denied=1",
            "existing=1",
            "nested=1",
            "moved=1"
        ],
        "{}",
        ran.stderr
    );
    assert_eq!(fs::read(workspace.join("allowed")).expect("written"), b"x");
    assert_eq!(fs::read(state.join("tmp/log")).expect("written"), b"x");
    assert_eq!(
        fs::read(state.join("existing")).expect("unchanged"),
        b"before"
    );
    assert!(!outside.join("new").exists() && !state.join("new").exists());
    assert!(!state.join("nested").exists() && !workspace.join("moved").exists());
}

/// A deny holds a path, not an inode. Each writable directory above it is
/// a mount point, so none can be renamed aside to plant another in its
/// place.
#[test]
fn a_directory_above_a_deny_cannot_be_renamed_aside() {
    let Some(wrapper) = wrapper_or_skip("a_directory_above_a_deny_cannot_be_renamed_aside") else {
        return;
    };
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let key = workspace.join("a/b/key");
    fs::create_dir_all(workspace.join("a/b")).expect("the directories");
    fs::write(&key, b"before").expect("the denied file");
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.raw(["--bind".to_owned(), exact(&workspace), exact(&workspace)]);
    let modify = [deny(&exact(&key))];
    let rules = Rules::expand(&modify, None).expect("expand");
    mount_all(&mut plan, &rules);

    let ran = run(
        &plan,
        r#"
try write put "$WORKSPACE/a/b/key"
try upper mv "$WORKSPACE/a" "$WORKSPACE/aside"
try lower mv "$WORKSPACE/a/b" "$WORKSPACE/a/aside"
try removed rm "$WORKSPACE/a/b/key"
try sibling put "$WORKSPACE/a/b/other"
"#,
        &[("WORKSPACE", &workspace)],
    );

    assert_eq!(
        results(&ran),
        ["write=1", "upper=1", "lower=1", "removed=1", "sibling=0"],
        "{}",
        ran.stderr
    );
    assert_eq!(fs::read(&key).expect("unchanged"), b"before");
}

/// Intermediate directories above a deny inside a narrow re-allow stay
/// pinned as mount points after the re-allow binds over the outer deny.
#[test]
fn a_directory_above_a_deny_inside_a_narrow_reallow_cannot_be_renamed_aside() {
    let Some(wrapper) =
        wrapper_or_skip("a_directory_above_a_deny_inside_a_narrow_reallow_cannot_be_renamed_aside")
    else {
        return;
    };
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let state = workspace.join(".state");
    let scratch = state.join("tmp");
    let key = scratch.join("a/b/key");
    fs::create_dir_all(scratch.join("a/b")).expect("the directories");
    fs::write(&key, b"before").expect("the denied file");
    let plan = host_with_rules(
        wrapper,
        &[
            subtree(&workspace),
            deny(&subtree(&state)),
            subtree(&scratch),
            deny(&exact(&key)),
        ],
    );

    let ran = run(
        &plan,
        r#"
try write put "$SCRATCH/a/b/key"
try upper mv "$SCRATCH/a" "$SCRATCH/aside"
try lower mv "$SCRATCH/a/b" "$SCRATCH/a/aside"
try removed rm "$SCRATCH/a/b/key"
try sibling put "$SCRATCH/a/b/other"
"#,
        &[("SCRATCH", &scratch)],
    );

    assert_eq!(
        results(&ran),
        ["write=1", "upper=1", "lower=1", "removed=1", "sibling=0"],
        "{}",
        ran.stderr
    );
    assert_eq!(fs::read(&key).expect("unchanged"), b"before");
}

/// When a broader positive bind covers an earlier narrower writable bind,
/// a deny's parent stays pinned so it cannot be renamed aside.
#[test]
fn a_deny_parent_covered_by_a_broader_bind_cannot_be_renamed_aside() {
    let Some(wrapper) =
        wrapper_or_skip("a_deny_parent_covered_by_a_broader_bind_cannot_be_renamed_aside")
    else {
        return;
    };
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let parent = workspace.join("a");
    let key = parent.join("key");
    fs::create_dir_all(&parent).expect("the directories");
    fs::write(&key, b"before").expect("the denied file");

    let from_rules = host_with_rules(
        wrapper.clone(),
        &[subtree(&parent), subtree(&workspace), deny(&exact(&key))],
    );
    let mut from_raw = Plan::host_readonly(wrapper).expect("the host view");
    from_raw.raw(["--bind".to_owned(), exact(&parent), exact(&parent)]);
    let modify = [subtree(&workspace), deny(&exact(&key))];
    let rules = Rules::expand(&modify, None).expect("expand the rules");
    mount_all(&mut from_raw, &rules);

    for (case, plan) in [("narrow positive rule", from_rules), ("raw bind", from_raw)] {
        let ran = run(
            &plan,
            r#"
try write put "$WORKSPACE/a/key"
try moved mv "$WORKSPACE/a" "$WORKSPACE/aside"
try removed rm "$WORKSPACE/a/key"
try sibling put "$WORKSPACE/a/other"
"#,
            &[("WORKSPACE", &workspace)],
        );
        assert_eq!(
            results(&ran),
            ["write=1", "moved=1", "removed=1", "sibling=0"],
            "{case}: {}",
            ran.stderr
        );
        assert_eq!(fs::read(&key).expect("unchanged"), b"before", "{case}");
    }
}

/// Bubblewrap creates the missing parents of a mount on the private
/// `/tmp`, writable. Restored read-only first, they cannot be renamed
/// aside; without that, they can.
#[test]
fn a_deny_under_the_private_tmp_keeps_the_directories_above_it() {
    let Some(wrapper) =
        wrapper_or_skip("a_deny_under_the_private_tmp_keeps_the_directories_above_it")
    else {
        return;
    };
    let (_dir, root) = scratch_root();
    let key = root.join("workspace/key");
    fs::create_dir_all(root.join("workspace")).expect("the directory");
    fs::write(&key, b"before").expect("the denied file");
    let modify = [deny(&exact(&key))];
    let rules = Rules::expand(&modify, None).expect("expand the rules");
    let script = r#"
try read cat "$ROOT/workspace/key"
try write put "$ROOT/workspace/key"
try moved mv "$ROOT/workspace" "$ROOT/aside"
try planted sh -c 'mkdir "$1/workspace" && printf x > "$1/workspace/key"' sh "$ROOT"
"#;

    let mut restored = Plan::host_readonly(wrapper.clone()).expect("the host view");
    restored
        .restore_scratch(&rules)
        .expect("restore the parents");
    mount_all(&mut restored, &rules);
    let ran = run(&restored, script, &[("ROOT", &root)]);
    assert_eq!(
        results(&ran),
        ["read=0", "write=1", "moved=1", "planted=1"],
        "{}",
        ran.stderr
    );

    // The same rules without the restore: the parent moves, and a file is
    // planted where the denied one was.
    let mut bare = Plan::host_readonly(wrapper).expect("the host view");
    mount_all(&mut bare, &rules);
    let ran = run(&bare, script, &[("ROOT", &root)]);
    assert_eq!(
        results(&ran),
        ["read=0", "write=1", "moved=0", "planted=0"],
        "{}",
        ran.stderr
    );
    assert_eq!(fs::read(&key).expect("unchanged on the host"), b"before");
}

#[test]
fn a_mask_shows_the_stand_in_and_an_empty_file() {
    let Some(wrapper) = wrapper_or_skip("a_mask_shows_the_stand_in_and_an_empty_file") else {
        return;
    };
    let (_dir, root) = root();
    let (sentinel, home, token) = (root.join("empty"), root.join("home"), root.join("token"));
    fs::create_dir(&sentinel).expect("the stand-in");
    fs::create_dir(&home).expect("the masked directory");
    fs::write(home.join("key"), b"secret\n").expect("a file in it");
    fs::write(&token, b"secret\n").expect("the masked file");
    fs::write(root.join("open"), b"open\n").expect("a file beside them");
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.mask(
        &Mask {
            sentinel,
            targets: vec![home.clone()],
            files: vec![token.clone()],
        },
        &Mounts::host().expect("the mount table"),
    )
    .expect("mask");

    let ran = run(
        &plan,
        r#"
try key cat "$MASKED/key"
echo "entries=$(ls -A "$MASKED" | wc -l)"
try create put "$MASKED/new"
try token cat "$TOKEN"
echo "bytes=$(cat "$TOKEN" | wc -c)"
try beside cat "$ROOT/open"
"#,
        &[("MASKED", &home), ("TOKEN", &token), ("ROOT", &root)],
    );

    assert_eq!(
        results(&ran),
        [
            "key=1",
            "entries=0",
            "create=1",
            "token=0",
            "bytes=0",
            "beside=0"
        ],
        "{}",
        ran.stderr
    );
    assert!(!ran.stdout.contains("secret"), "{}", ran.stdout);
    assert_eq!(fs::read(&token).expect("unchanged"), b"secret\n");
}

#[test]
fn a_hidden_directory_is_empty_and_what_is_written_there_stays_inside() {
    let Some(wrapper) =
        wrapper_or_skip("a_hidden_directory_is_empty_and_what_is_written_there_stays_inside")
    else {
        return;
    };
    let (_dir, root) = root();
    let (cache, token) = (root.join("cache"), root.join("token"));
    fs::create_dir(&cache).expect("the hidden directory");
    fs::write(cache.join("old"), b"secret\n").expect("a file in it");
    fs::write(&token, b"secret\n").expect("the hidden file");
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.hide(
        &[cache.clone(), token.clone()],
        &Mounts::host().expect("the mount table"),
    )
    .expect("hide");

    let ran = run(
        &plan,
        r#"
echo "entries=$(ls -A "$CACHE" | wc -l)"
try create put "$CACHE/new"
echo "content=$(cat "$TOKEN" 2>/dev/null)"
"#,
        &[("CACHE", &cache), ("TOKEN", &token)],
    );

    assert_eq!(
        results(&ran),
        ["entries=0", "create=0", "content="],
        "{}",
        ran.stderr
    );
    assert!(cache.join("old").exists() && !cache.join("new").exists());
    assert_eq!(fs::read(&token).expect("unchanged"), b"secret\n");
}

/// A second stand-in beneath the first would need a mount point on a
/// read-only filesystem, and the sandbox would not start.
#[test]
fn a_mask_of_nested_directories_starts_and_shows_the_stand_in() {
    let Some(wrapper) =
        wrapper_or_skip("a_mask_of_nested_directories_starts_and_shows_the_stand_in")
    else {
        return;
    };
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    let inner = home.join("inner");
    fs::create_dir(&sentinel).expect("the stand-in");
    fs::create_dir_all(&inner).expect("the masked directories");
    fs::write(inner.join("key"), b"secret\n").expect("a file in them");

    for targets in [
        vec![home.clone(), inner.clone()],
        vec![inner.clone(), home.clone()],
    ] {
        let mut plan = Plan::host_readonly(wrapper.clone()).expect("the host view");
        plan.mask(
            &Mask {
                sentinel: sentinel.clone(),
                targets: targets.clone(),
                files: Vec::new(),
            },
            &Mounts::host().expect("the mount table"),
        )
        .expect("mask");

        let ran = run(
            &plan,
            r#"echo "entries=$(ls -A "$MASKED" | wc -l)""#,
            &[("MASKED", &home)],
        );

        assert_eq!(results(&ran), ["entries=0"], "{targets:?}: {}", ran.stderr);
    }
}

#[test]
fn a_hidden_directory_does_not_name_what_is_hidden_beneath_it() {
    let Some(wrapper) =
        wrapper_or_skip("a_hidden_directory_does_not_name_what_is_hidden_beneath_it")
    else {
        return;
    };
    let (_dir, root) = root();
    let config = root.join("config");
    let (inner, token) = (config.join("inner"), config.join("token"));
    fs::create_dir_all(&inner).expect("the hidden directories");
    fs::write(&token, b"secret\n").expect("a hidden file");

    for paths in [
        [config.clone(), inner.clone(), token.clone()],
        [token.clone(), inner.clone(), config.clone()],
    ] {
        let mut plan = Plan::host_readonly(wrapper.clone()).expect("the host view");
        plan.hide(&paths, &Mounts::host().expect("the mount table"))
            .expect("hide");

        let ran = run(
            &plan,
            r#"echo "entries=$(ls -A "$CONFIG" | wc -l)""#,
            &[("CONFIG", &config)],
        );

        assert_eq!(results(&ran), ["entries=0"], "{paths:?}: {}", ran.stderr);
    }
}

/// A descriptor handed to the child at the number a mount source holds in
/// the parent does not take the source's place.
#[test]
fn an_inherited_descriptor_does_not_replace_a_mount_source() {
    let Some(wrapper) = wrapper_or_skip("an_inherited_descriptor_does_not_replace_a_mount_source")
    else {
        return;
    };
    let (_dir, root) = root();
    let (workspace, original) = (root.join("workspace"), root.join("original"));
    fs::create_dir(&workspace).expect("the workspace");
    fs::write(root.join("credential"), b"CREDENTIAL").expect("the credential");
    let credential = fs::File::open(root.join("credential")).expect("open the credential");
    let text = exact(&workspace);
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.raw(["--bind", text.as_str(), text.as_str()]);
    plan.bind_by_descriptor(vec![Authority {
        destination: workspace.clone(),
        source: Arc::new(fs::File::open(&workspace).expect("open the workspace")),
    }])
    .expect("bind by descriptor");
    let number = plan.evidence()[0].source_fd;
    plan.inherit(&[Inherited {
        source: Arc::new(credential),
        target: number,
    }]);
    fs::rename(&workspace, &original).expect("move the workspace aside");
    fs::create_dir(&workspace).expect("a replacement");

    let ran = run(
        &plan,
        &format!(
            "echo \"read=$(cat /proc/self/fd/{number})\"\ntry written put \"$WORKSPACE/file\"\n"
        ),
        &[("WORKSPACE", &workspace)],
    );

    assert_eq!(
        results(&ran),
        ["read=CREDENTIAL", "written=0"],
        "{}",
        ran.stderr
    );
    assert!(
        original.join("file").exists(),
        "the opened object is written"
    );
}

/// The kernel's own table: this test runs itself again inside a sandbox
/// that binds an outside directory beneath the one then hidden.
#[test]
fn a_real_mount_beneath_a_hidden_directory_is_checked_elsewhere() {
    const INNER: &str = "CW_SANDBOX_TEST_HIDE";
    const NAME: &str = "a_real_mount_beneath_a_hidden_directory_is_checked_elsewhere";

    if let Some(home) = std::env::var_os(INNER) {
        let mounts = Mounts::host().expect("the mount table");
        let hidden = Plan::render_only().hide(&[PathBuf::from(home)], &mounts);
        assert!(matches!(hidden, Err(Error::Mask { .. })), "{hidden:?}");
        writeln!(io::stdout(), "inner=refused").expect("report the answer");
        return;
    }
    let Some(wrapper) = wrapper_or_skip(NAME) else {
        return;
    };
    let (_dir, root) = root();
    let (home, source) = (root.join("home"), root.join("source"));
    fs::create_dir_all(home.join("sub")).expect("the hidden directory");
    fs::create_dir(&source).expect("the bound directory");
    let (source_text, sub_text) = (exact(&source), exact(&home.join("sub")));
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.raw(["--bind", source_text.as_str(), sub_text.as_str()]);
    let program = std::env::current_exe().expect("this test binary");
    let mut command = plan
        .confine(&program, ["--exact", NAME, "--nocapture"])
        .expect("the trusted wrapper");
    command.env(INNER, &home);

    let ran = finish(command);

    assert_eq!(ran.status, Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("inner=refused"), "{}", ran.stdout);
}

/// As above, where the other path is a mount of the hidden file alone.
#[test]
fn a_real_mount_of_one_file_is_checked_elsewhere() {
    const INNER: &str = "CW_SANDBOX_TEST_HIDE_FILE";
    const NAME: &str = "a_real_mount_of_one_file_is_checked_elsewhere";

    if let Some(home) = std::env::var_os(INNER) {
        let home = PathBuf::from(home);
        let mounts = Mounts::host().expect("the mount table");
        let file = Plan::render_only().hide(&[home.join("file")], &mounts);
        assert!(matches!(file, Err(Error::Mask { .. })), "{file:?}");
        let directory = Plan::render_only().hide(&[home], &mounts);
        assert!(
            matches!(directory, Err(Error::Mask { .. })),
            "{directory:?}"
        );
        writeln!(io::stdout(), "inner=refused").expect("report the answer");
        return;
    }
    let Some(wrapper) = wrapper_or_skip(NAME) else {
        return;
    };
    let (_dir, root) = root();
    let (home, outside) = (root.join("home"), root.join("outside"));
    fs::create_dir(&home).expect("the hidden directory");
    fs::write(home.join("file"), b"secret\n").expect("the hidden file");
    fs::write(&outside, b"").expect("the mount point");
    let (file_text, outside_text) = (exact(&home.join("file")), exact(&outside));
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.raw(["--bind", file_text.as_str(), outside_text.as_str()]);
    let program = std::env::current_exe().expect("this test binary");
    let mut command = plan
        .confine(&program, ["--exact", NAME, "--nocapture"])
        .expect("the trusted wrapper");
    command.env(INNER, &home);

    let ran = finish(command);

    assert_eq!(ran.status, Some(0), "{}\n{}", ran.stdout, ran.stderr);
    assert!(ran.stdout.contains("inner=refused"), "{}", ran.stdout);
}

/// A descriptor names the object that was opened. Replacing the path
/// afterwards does not change what the child writes to.
#[test]
fn a_descriptor_mount_is_the_object_that_was_opened() {
    let Some(wrapper) = wrapper_or_skip("a_descriptor_mount_is_the_object_that_was_opened") else {
        return;
    };
    let (_dir, root) = root();
    let (workspace, original) = (root.join("workspace"), root.join("original"));
    fs::create_dir(&workspace).expect("the workspace");
    let text = exact(&workspace);
    let opened = Arc::new(fs::File::open(&workspace).expect("open the workspace"));
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.raw(["--bind", text.as_str(), text.as_str()]);
    plan.bind_by_descriptor(vec![Authority {
        destination: workspace.clone(),
        source: opened,
    }])
    .expect("bind by descriptor");

    // The path now names another directory.
    fs::rename(&workspace, &original).expect("move the workspace aside");
    fs::create_dir(&workspace).expect("a replacement");
    let ran = run(
        &plan,
        r#"try written put "$WORKSPACE/file""#,
        &[("WORKSPACE", &workspace)],
    );

    assert_eq!(results(&ran), ["written=0"], "{}", ran.stderr);
    assert!(
        original.join("file").exists(),
        "the opened object is written"
    );
    assert!(!workspace.join("file").exists(), "the replacement is not");
}

#[test]
fn a_pinned_mount_is_what_was_checked_and_a_link_is_refused() {
    let Some(wrapper) = wrapper_or_skip("a_pinned_mount_is_what_was_checked_and_a_link_is_refused")
    else {
        return;
    };
    let (_dir, root) = root();
    let (workspace, original) = (root.join("workspace"), root.join("original"));
    fs::create_dir(&workspace).expect("the workspace");
    let text = exact(&workspace);
    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    plan.raw(["--bind", text.as_str(), text.as_str()]);
    let linked_root = root.join("linked-root");
    symlink(&root, &linked_root).expect("a link to the pin root");
    plan.pin(&linked_root).expect("pin");
    assert!(!has(&plan, &["--bind", &text, &text]), "{plan:?}");

    fs::rename(&workspace, &original).expect("move the workspace aside");
    fs::create_dir(&workspace).expect("a replacement");
    let ran = run(
        &plan,
        r#"try written put "$WORKSPACE/file""#,
        &[("WORKSPACE", &workspace)],
    );

    assert_eq!(results(&ran), ["written=0"], "{}", ran.stderr);
    assert!(original.join("file").exists() && !workspace.join("file").exists());

    // A path that has become a link, or lies behind one, is not the object
    // that was checked.
    symlink(&original, root.join("link")).expect("a link");
    for path in [root.join("link"), root.join("link/file")] {
        let text = exact(&path);
        let mut plan = Plan::render_only();
        plan.raw(["--ro-bind", text.as_str(), text.as_str()]);
        let before = plan.args().to_vec();
        let pinned = plan.pin(&root);
        assert!(
            matches!(&pinned, Err(Error::Changed { path: changed }) if *changed == path),
            "{pinned:?}"
        );
        assert_eq!(plan.args(), before);
    }
}

/// A linked worktree under `/tmp` keeps its Git metadata, read-only, and
/// the rest of the host's `/tmp` stays hidden.
#[test]
fn a_worktree_under_tmp_keeps_its_git_metadata_and_nothing_else() {
    let Some(wrapper) =
        wrapper_or_skip("a_worktree_under_tmp_keeps_its_git_metadata_and_nothing_else")
    else {
        return;
    };
    let (_dir, root) = scratch_root();
    let (git, worktree) = (root.join("repo/.git"), root.join("worktree"));
    let linked = git.join("worktrees/linked");
    fs::create_dir_all(&linked).expect("the worktree's Git directory");
    fs::create_dir(&worktree).expect("the worktree");
    fs::write(git.join("HEAD"), b"common\n").expect("the common directory");
    fs::write(linked.join("HEAD"), b"linked\n").expect("the worktree's own");
    fs::write(linked.join("commondir"), b"../..\n").expect("the common pointer");
    fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", linked.display()),
    )
    .expect("the worktree pointer");
    fs::write(root.join("secret"), b"secret\n").expect("other host scratch");

    let mut plan = Plan::host_readonly(wrapper).expect("the host view");
    let before = plan.args().len();
    plan.git_metadata(&worktree).expect("the Git metadata");
    let added = &plan.args()[before..];
    assert_eq!(
        [&added[0], &added[2], &added[3], &added[5]],
        [
            "--ro-bind-fd",
            exact(&git).as_str(),
            "--ro-bind-fd",
            exact(&linked).as_str()
        ],
        "{added:?}"
    );

    let ran = run(
        &plan,
        r#"
try common cat "$ROOT/repo/.git/HEAD"
try linked cat "$ROOT/repo/.git/worktrees/linked/HEAD"
try write put "$ROOT/repo/.git/HEAD"
try secret cat "$ROOT/secret"
"#,
        &[("ROOT", &root)],
    );
    assert_eq!(
        results(&ran),
        ["common=0", "linked=0", "write=1", "secret=1"],
        "{}",
        ran.stderr
    );
}

#[test]
fn a_git_common_directory_cannot_expose_all_of_tmp() {
    let (_dir, root) = scratch_root();
    let mut plan = Plan::render_only();
    // A pointer that names all of `/tmp` would show every host file there.
    let crafted = root.join("crafted");
    fs::create_dir_all(crafted.join("metadata")).expect("a Git directory");
    fs::create_dir(crafted.join("workspace")).expect("a worktree");
    fs::write(crafted.join("workspace/.git"), b"gitdir: ../metadata\n").expect("the pointer");
    fs::write(crafted.join("metadata/commondir"), b"/tmp\n").expect("a crafted common pointer");
    fs::write(crafted.join("metadata/HEAD"), b"ref: refs/heads/main\n").expect("a Git HEAD");
    let refused = plan.git_metadata(&crafted.join("workspace"));
    assert!(
        matches!(&refused, Err(Error::Git { path, reason })
        if path == Path::new("/tmp")
            && *reason == "it must be a directory narrower than the host's /tmp"),
        "{refused:?}"
    );
}

#[test]
fn an_empty_root_holds_only_the_runtime_and_no_network() {
    let Some(wrapper) = wrapper_or_skip("an_empty_root_holds_only_the_runtime_and_no_network")
    else {
        return;
    };
    let runtime: Vec<PathBuf> = [
        "/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32",
    ]
    .map(PathBuf::from)
    .into();
    let build = |network| {
        let mut plan = Plan::empty_root(wrapper.clone(), network);
        plan.runtime(&runtime, &[], &[]).expect("the runtime table");
        plan
    };

    let ran = run(
        &build(Network::None),
        &format!("try etc test -e /etc\ntry home test -e /home\ntry usr test -d /usr\n{LINKS}"),
        &[],
    );
    assert_eq!(
        results(&ran),
        ["etc=1", "home=1", "usr=0", "links=1"],
        "{}",
        ran.stderr
    );

    let host = fs::read_to_string("/proc/net/dev")
        .expect("the host's interfaces")
        .lines()
        .filter(|line| line.contains(':'))
        .count();
    let ran = run(&build(Network::Host), LINKS, &[]);
    assert_eq!(results(&ran), [format!("links={host}")], "{}", ran.stderr);
}

/// A directory shown a second time carries the denies of the first.
#[test]
fn an_alias_carries_the_denies_of_the_directory_it_shows() {
    let Some(wrapper) = wrapper_or_skip("an_alias_carries_the_denies_of_the_directory_it_shows")
    else {
        return;
    };
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let state = workspace.join(".state");
    fs::create_dir_all(&state).expect("the denied directory");
    let link = root.join("linked");
    symlink(&workspace, &link).expect("workspace link");
    let mut plan = host_with_rules(
        wrapper,
        &[subtree(&workspace), deny(&subtree(&link.join(".state")))],
    );
    let (_scratch, readonly) = scratch_root();
    fs::write(readonly.join("marker"), b"present").expect("readable marker");
    plan.alias(&[
        (link, PathBuf::from("/tmp/build")),
        (readonly, PathBuf::from("/tmp/readonly")),
    ])
    .expect("aliases");

    let ran = run(
        &plan,
        r#"
try visible test -f /tmp/readonly/marker
try readonly put /tmp/readonly/new
try allowed put /tmp/build/allowed
try denied put /tmp/build/.state/new
try direct put "$WORKSPACE/.state/new"
"#,
        &[("WORKSPACE", &workspace)],
    );

    assert_eq!(
        results(&ran),
        [
            "visible=0",
            "readonly=1",
            "allowed=0",
            "denied=1",
            "direct=1"
        ],
        "{}",
        ran.stderr
    );
    assert!(workspace.join("allowed").exists() && !state.join("new").exists());
}

/// Take a write record lock on all of `file` for this process.
fn lock_record(file: &fs::File) {
    let lock = write_lock();
    // SAFETY: `file` is open for the call and `lock` is a valid `flock`.
    let taken = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &raw const lock) };
    assert_eq!(taken, 0, "{}", io::Error::last_os_error());
}

/// A write lock over a whole file, as `fcntl` takes it.
fn write_lock() -> libc::flock {
    // SAFETY: an all-zero `flock` is a valid value: from offset 0, any length.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK.try_into().expect("the lock type");
    lock.l_whence = libc::SEEK_SET.try_into().expect("the origin");
    lock
}

/// Whether a second process finds `file` locked. A record lock belongs to
/// the process that took it, so only another one can see it.
fn another_process_finds_a_lock(file: &fs::File) -> bool {
    let mut lock = write_lock();
    // SAFETY: the child calls only `fcntl` and `_exit`, which are
    // async-signal-safe.
    let child = unsafe { libc::fork() };
    assert!(child >= 0, "{}", io::Error::last_os_error());
    if child == 0 {
        // SAFETY: as above; `file` is open in the child and `lock` is valid.
        unsafe {
            let asked = libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &raw mut lock);
            let held = i32::from(lock.l_type) != libc::F_UNLCK;
            libc::_exit(if asked != 0 { 2 } else { i32::from(held) });
        }
    }
    let mut status = 0;
    // SAFETY: `child` is this process's child and `status` a valid out pointer.
    let waited = unsafe { libc::waitpid(child, &raw mut status, 0) };
    assert_eq!(waited, child, "{}", io::Error::last_os_error());
    assert!(libc::WIFEXITED(status) && libc::WEXITSTATUS(status) < 2);
    libc::WEXITSTATUS(status) == 1
}

/// A plan that binds one file twice opens a second descriptor for it, and
/// dropping the plan leaves the caller's record lock in place. So does the
/// copy made for a source on an inherited number, at launch.
#[test]
fn a_plans_own_descriptors_release_no_record_lock() {
    let Some(wrapper) = wrapper_or_skip("a_plans_own_descriptors_release_no_record_lock") else {
        return;
    };
    let (_dir, root) = root();
    let (file, seen) = (root.join("locked"), root.join("seen"));
    fs::write(&file, b"x").expect("the file");
    fs::write(&seen, b"").expect("the second destination");
    let opened = Arc::new(
        fs::File::options()
            .read(true)
            .write(true)
            .open(&file)
            .expect("open the file"),
    );
    lock_record(&opened);
    assert!(another_process_finds_a_lock(&opened), "the lock is taken");

    for inherited in [false, true] {
        let mut plan = Plan::empty_root(wrapper.clone(), Network::Host);
        let (text, elsewhere) = (exact(&file), exact(&seen));
        plan.raw(["--bind", &text, &text, "--ro-bind", &text, &elsewhere]);
        plan.bind_by_descriptor(vec![Authority {
            destination: file.clone(),
            source: opened.clone(),
        }])
        .expect("bind by descriptor");
        if inherited {
            // A target above the source's number, so the plan copies it.
            plan.inherit(&[Inherited {
                source: opened.clone(),
                target: opened.as_raw_fd() + 100,
            }]);
        }
        let command = plan.confine("/bin/true", [""; 0]).expect("the command");
        drop((plan, command));

        assert!(
            another_process_finds_a_lock(&opened),
            "inherited: {inherited}"
        );
    }
}
