//! The Bubblewrap arguments a plan writes, and what it refuses to write.
//!
//! Nothing here starts a child, so these run on every Unix host. What the
//! kernel then does with the arguments is in `bwrap_enforce.rs`.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "argument fixture: builds the trees the rules name and reads back what a clause \
              created"
)]
#![expect(
    clippy::disallowed_types,
    reason = "argument fixture: opens a directory to hand its descriptor to the plan"
)]

use cw_sandbox::Error;
use cw_sandbox::bwrap::{
    Authority, Mask, Mounts, Network, PathKind, Plan, Rules, Unmountable, Wrapper,
    prepare_write_grants, write_grants,
};
use cw_sandbox::rule::WriteScope;
use std::fs;
use std::os::fd::AsFd as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

/// What every plan from `Plan::render_only` starts with.
const START: [&str; 12] = [
    "--die-with-parent",
    "--new-session",
    "--unshare-all",
    "--share-net",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--tmpfs",
    "/tmp",
    "--remount-ro",
    "/",
];

/// Where the object whose other appearance matters sits.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Place {
    /// A plain entry of the outer mount, and itself what is hidden.
    InHolder,
    /// A mount point, and itself what is hidden.
    MountPoint,
    /// A mount point directly beneath the hidden directory.
    Beneath,
    /// A mount point two levels beneath the hidden directory.
    FurtherBeneath,
}

/// What the other mount shows, relative to that object.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shows {
    Same,
    Parent,
    /// Something inside it. A file has nothing inside it.
    Inside,
}

/// What stands where a Git pointer file is expected.
#[derive(Debug, Clone, Copy)]
enum Pointer {
    /// A link to a pointer that would otherwise be read.
    Link,
    /// A fifo, or for `commondir` a directory.
    NotAFile,
    /// A pointer padded past the size limit.
    TooLarge,
}

/// One row: a fixture, the mounts in it and the path `alias` reports.
struct Row {
    label: String,
    _dir: tempfile::TempDir,
    root: PathBuf,
    target: PathBuf,
    lines: Vec<String>,
    reported: Option<PathBuf>,
}

/// The object `s` and what is hidden, built for `place`.
struct Fixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    target: PathBuf,
    object: PathBuf,
    /// The device and in-filesystem parent of `object`.
    device: &'static str,
    base: &'static str,
    lines: Vec<String>,
}

impl Fixture {
    fn new(is_file: bool, place: Place) -> Self {
        let (dir, root) = self::root();
        let (target, object) = match place {
            Place::InHolder | Place::MountPoint => (root.join("p/s"), root.join("p/s")),
            Place::Beneath => (root.join("t"), root.join("t/s")),
            Place::FurtherBeneath => (root.join("t"), root.join("t/a/s")),
        };
        fs::create_dir_all(object.parent().expect("a parent")).expect("the parents");
        if is_file {
            fs::write(&object, b"x").expect("the file");
        } else {
            fs::create_dir_all(object.join("sub")).expect("the directory");
        }
        fs::create_dir(root.join("empty")).expect("the stand-in");
        let (device, base) = if place == Place::InHolder {
            ("8:1", "/p")
        } else {
            ("8:2", "/d")
        };
        let mut fixture = Self {
            _dir: dir,
            root,
            target,
            object,
            device,
            base,
            lines: Vec::new(),
        };
        if place != Place::InHolder {
            let inside = format!("{base}/s");
            let object = fixture.object.clone();
            fixture.mount(device, &inside, &object);
        }
        fixture
    }

    /// The directory of the filesystem a mount showing `shows` has as root.
    fn inside(&self, shows: Shows) -> String {
        match shows {
            Shows::Same => format!("{}/s", self.base),
            Shows::Parent => self.base.to_owned(),
            Shows::Inside => format!("{}/s/sub", self.base),
        }
    }

    /// Add a table line mounting `inside` of `device` at `point`.
    fn mount(&mut self, device: &str, inside: &str, point: &Path) {
        let id = 31 + self.lines.len();
        let point = format!(
            "ROOT/{}",
            point
                .strip_prefix(&self.root)
                .expect("in the root")
                .display()
        );
        self.lines.push(format!(
            "{id} 30 {device} {inside} {point} rw - ext4 /dev/x rw"
        ));
    }

    /// Make `at`, a mount point, show `shows` of the object, and add its
    /// line with `device`. Returns where the object, or its part, appears.
    fn show(&mut self, at: &Path, shows: Shows, device: &str) -> PathBuf {
        let (stands_for, appears) = match shows {
            Shows::Same => (self.object.clone(), at.to_path_buf()),
            Shows::Inside => (self.object.join("sub"), at.to_path_buf()),
            Shows::Parent => (
                self.object.parent().expect("a parent").to_path_buf(),
                at.join("s"),
            ),
        };
        let inside = self.inside(shows);
        // Links stand in for the mounts: each names what the mount shows.
        symlink(stands_for, at).expect("the mount");
        self.mount(device, &inside, at);
        appears
    }

    /// Mount something else over `point`, so it no longer shows the object.
    fn cover(&mut self, point: &Path) {
        self.mount("8:7", "/", point);
    }

    fn row(self, label: String, reported: Option<PathBuf>) -> Row {
        Row {
            label,
            _dir: self._dir,
            root: self.root,
            target: self.target,
            lines: self.lines,
            reported,
        }
    }
}

/// A temporary root, as the filesystem resolves it.
fn root() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("temporary root");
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

/// `path` as a mount table writes it: a space, a tab, a newline and a
/// backslash as a backslash and three octal digits.
fn table_text(path: &Path) -> String {
    exact(path)
        .replace('\\', "\\134")
        .replace(' ', "\\040")
        .replace('\t', "\\011")
        .replace('\n', "\\012")
}

/// The options a clause appended to a plan from `Plan::render_only`.
fn added(plan: &Plan) -> Vec<&str> {
    plan.args()[START.len()..]
        .iter()
        .map(String::as_str)
        .collect()
}

/// A plan with the rule clause applied, and what the clause returned.
fn mounted(modify: &[String], unmountable: Unmountable) -> (Plan, Vec<String>) {
    let rules = Rules::expand(modify, None).expect("expand the rules");
    let mut plan = Plan::render_only();
    let dropped = plan
        .rules(&rules, unmountable)
        .expect("mount the rules")
        .grants
        .into_iter()
        .map(|unsatisfied| unsatisfied.rule)
        .collect();
    (plan, dropped)
}

/// Mount `rules` onto `plan`, with nothing left unmounted.
fn mount_all(plan: &mut Plan, rules: &Rules<'_>) {
    let unmounted = plan
        .rules(rules, Unmountable::Refuse)
        .expect("mount the rules");
    assert!(unmounted.grants.is_empty(), "{unmounted:?}");
    assert!(unmounted.denies.is_empty(), "{unmounted:?}");
}

/// The error the rule clause gives for `modify`, with the plan it left.
fn refused(modify: &[String], unmountable: Unmountable) -> (Error, Plan) {
    let rules = Rules::expand(modify, None).expect("expand the rules");
    let mut plan = Plan::render_only();
    let error = plan
        .rules(&rules, unmountable)
        .expect_err("the clause must refuse");
    (error, plan)
}

#[test]
fn a_plan_starts_from_the_namespaces_and_a_private_tmp() {
    assert_eq!(Plan::render_only().args(), START);
    assert_eq!(
        Plan::empty_root(Wrapper::Host, Network::None).args(),
        [
            "--unshare-all",
            "--new-session",
            "--die-with-parent",
            "--proc",
            "/proc",
            "--dev",
            "/dev"
        ]
    );
    assert_eq!(
        Plan::empty_root(Wrapper::Host, Network::Host).args(),
        [
            "--unshare-all",
            "--new-session",
            "--die-with-parent",
            "--share-net",
            "--proc",
            "/proc",
            "--dev",
            "/dev"
        ]
    );
}

/// The host view is one read-only bind per entry of `/`, with a link kept
/// as a link, and never the host's `/tmp`, `/dev` or `/proc`.
#[test]
fn the_host_view_binds_each_entry_of_the_root_and_keeps_tmp_private() {
    let plan = Plan::host_readonly(Wrapper::Host).expect("the host view");
    let args = plan.args();
    let has = |window: [&str; 3]| args.windows(3).any(|args| args == window);

    assert_eq!(args[..4], START[..4]);
    assert_eq!(args[args.len() - 8..], START[4..]);
    if cfg!(target_os = "linux") {
        for entry in Path::new("/").read_dir().expect("list the root") {
            let path = entry.expect("an entry").path();
            let name = path.to_str().expect("a UTF-8 entry");
            if matches!(name, "/tmp" | "/dev" | "/proc") {
                assert!(!has(["--ro-bind", name, name]), "{name} is bound");
            } else if path.is_symlink() {
                let target = path.read_link().expect("read the link");
                let target = target.to_str().expect("a UTF-8 target");
                assert!(has(["--symlink", target, name]), "{name} is not a link");
            } else {
                assert!(has(["--ro-bind", name, name]), "{name} is not bound");
            }
        }
    } else {
        assert_eq!(args[4..7], ["--ro-bind", "/", "/"]);
    }
}

/// An option is text. A path with another spelling would name another
/// path, so one that is not UTF-8 is refused and nothing is written.
#[test]
fn a_path_that_is_not_utf8_is_refused_not_respelled() {
    use std::os::unix::ffi::OsStrExt as _;

    let name = PathBuf::from(std::ffi::OsStr::from_bytes(b"/cw-golden/\xff"));
    let mut plan = Plan::render_only();

    let chdir = plan.chdir(&name);
    let alias = plan.alias(&[(PathBuf::from("/cw-golden"), name.clone())]);
    let runtime = plan.runtime(&[], &[], &[PathBuf::from("/"), name.clone()]);

    for refused in [chdir, alias] {
        assert!(
            matches!(&refused, Err(Error::NotText { path, .. }) if *path == name),
            "{refused:?}"
        );
    }
    // The path does not exist, so the runtime table has nothing to bind.
    runtime.expect("an absent path is skipped");
    plan.chdir(Path::new("/cw-golden/workspace"))
        .expect("a working directory");
    assert_eq!(
        added(&plan),
        ["--ro-bind", "/", "/", "--chdir", "/cw-golden/workspace"]
    );
}

#[test]
fn a_plan_for_reading_arguments_cannot_launch() {
    let none = std::iter::empty::<&str>();
    let rendered = Plan::render_only().confine("/bin/true", none.clone());
    assert!(matches!(rendered, Err(Error::RenderOnly)), "{rendered:?}");

    let launchable = Plan::empty_root(Wrapper::Host, Network::None).confine("/bin/true", none);
    if cfg!(target_os = "linux") {
        let command = launchable.expect("a command");
        assert_eq!(command.get_program(), "/usr/bin/bwrap");
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args[args.len() - 2..], ["--", "/bin/true"]);
        assert_eq!(command.get_envs().count(), 0);
    } else {
        assert!(
            matches!(launchable, Err(Error::NotLinux { .. })),
            "{launchable:?}"
        );
    }
}

#[test]
fn a_deny_is_mounted_after_the_writable_root_above_it() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let state = workspace.join(".state");
    fs::create_dir_all(&state).expect("the denied directory");
    let modify = [subtree(&workspace), deny(&subtree(&state))];

    let (plan, dropped) = mounted(&modify, Unmountable::Refuse);
    let (again, _) = mounted(&modify, Unmountable::Refuse);

    let (workspace, state) = (exact(&workspace), exact(&state));
    assert_eq!(
        added(&plan),
        [
            "--bind",
            &workspace,
            &workspace,
            "--ro-bind",
            &state,
            &state
        ]
    );
    assert_eq!(dropped, Vec::<String>::new());
    assert_eq!(plan.args(), again.args());
}

/// Each writable directory above a mounted deny is bound onto itself, so
/// it is a mount point and cannot be renamed aside with the deny in it.
#[test]
fn the_writable_directories_above_a_deny_become_mount_points() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let key = workspace.join("a/b/key");
    fs::create_dir_all(workspace.join("a/b")).expect("the directories");
    fs::write(&key, b"key\n").expect("the denied file");
    let modify = [subtree(&workspace), deny(&exact(&key))];

    let (plan, _) = mounted(&modify, Unmountable::Refuse);

    let (workspace, upper, lower, key) = (
        exact(&workspace),
        exact(&workspace.join("a")),
        exact(&workspace.join("a/b")),
        exact(&key),
    );
    assert_eq!(
        added(&plan),
        [
            "--bind",
            &workspace,
            &workspace,
            "--bind",
            &upper,
            &upper,
            "--bind",
            &lower,
            &lower,
            "--ro-bind",
            &key,
            &key
        ]
    );
}

/// A positive rule beneath an earlier deny is bound after that deny, in
/// rule order. One with no path on disk is returned, not dropped.
#[test]
fn a_narrow_reallow_is_bound_after_its_deny_and_an_absent_one_is_returned() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let state = workspace.join(".state");
    let scratch = state.join("tmp");
    let log = state.join("log");
    fs::create_dir_all(&scratch).expect("the re-allowed directory");
    let modify = [
        subtree(&workspace),
        deny(&subtree(&state)),
        subtree(&scratch),
        exact(&log),
    ];

    let (plan, dropped) = mounted(&modify, Unmountable::Refuse);

    let (workspace_text, state_text, scratch_text) =
        (exact(&workspace), exact(&state), exact(&scratch));
    assert_eq!(
        added(&plan),
        [
            "--bind",
            &workspace_text,
            &workspace_text,
            "--ro-bind",
            &state_text,
            &state_text,
            "--bind",
            &scratch_text,
            &scratch_text
        ]
    );
    assert_eq!(dropped, [exact(&log)]);
    assert!(!log.exists(), "the clause must not create a granted path");

    // Once the grant's path exists, the same rules bind it.
    let prepared = prepare_write_grants(&modify, &workspace).expect("prepare the grants");
    assert_eq!(prepared.created, std::slice::from_ref(&log));
    assert!(log.is_file());
    let (plan, dropped) = mounted(&modify, Unmountable::Refuse);
    let log = exact(&log);
    assert_eq!(added(&plan)[9..], ["--bind", &log, &log]);
    assert_eq!(dropped, Vec::<String>::new());
}

/// What a grant's path must be comes from the rule's form. A grant that a
/// later deny covers is not one.
#[test]
fn write_grants_are_the_narrow_reallows_the_list_still_allows() {
    let modify = [
        "/w/**".to_owned(),
        "!/w/.state/**".to_owned(),
        "/w/.state/tmp/**".to_owned(),
        "/w/.state/config.d".to_owned(),
        "/w/.state/*.log".to_owned(),
        "/w/.state/shadowed/**".to_owned(),
        "!/w/.state/shadowed/**".to_owned(),
    ];

    let grants = write_grants(&modify).expect("the grants");
    let found: Vec<_> = grants
        .iter()
        .map(|grant| (grant.rule.as_str(), grant.path.as_path(), grant.kind))
        .collect();

    assert_eq!(
        found,
        [
            (
                "/w/.state/tmp/**",
                Path::new("/w/.state/tmp"),
                PathKind::Directory
            ),
            (
                "/w/.state/config.d",
                Path::new("/w/.state/config.d"),
                PathKind::File
            ),
        ]
    );
}

#[test]
fn preparing_grants_creates_what_is_absent_inside_the_root_and_nothing_outside() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir_all(workspace.join(".state")).expect("the denied directory");
    fs::create_dir_all(outside.join(".state")).expect("the outside directory");
    let cache = workspace.join(".state/deep/cache");
    let foreign = outside.join(".state/tmp");
    let modify = [
        subtree(&root),
        deny(&subtree(&workspace.join(".state"))),
        subtree(&cache),
        deny(&subtree(&outside.join(".state"))),
        subtree(&foreign),
    ];

    let prepared = prepare_write_grants(&modify, &workspace).expect("prepare the grants");
    let again = prepare_write_grants(&modify, &workspace).expect("prepare them again");

    assert_eq!(prepared.created, std::slice::from_ref(&cache));
    let mode = |path: &Path| fs::metadata(path).expect("inspect").permissions().mode() & 0o7777;
    assert_eq!(mode(&cache), 0o700);
    assert_eq!(mode(&workspace.join(".state/deep")), 0o700);
    assert_eq!(prepared.unsatisfied.len(), 1);
    assert_eq!(prepared.unsatisfied[0].path, foreign);
    assert!(!foreign.exists());
    assert_eq!(again.created, Vec::<PathBuf>::new());
}

/// A granted path that a link redirects, at the path or above it, is
/// refused before anything is created through it.
#[test]
fn preparing_grants_refuses_a_path_a_link_redirects() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir_all(workspace.join(".state")).expect("the denied directory");
    fs::create_dir_all(&outside).expect("the link's target");
    symlink(&outside, workspace.join(".state/linked")).expect("a link out of the root");
    fs::write(workspace.join(".state/file"), b"").expect("a file");
    let grant = |rule: String| {
        [
            subtree(&workspace),
            deny(&subtree(&workspace.join(".state"))),
            rule,
        ]
    };

    for rule in [
        subtree(&workspace.join(".state/linked")),
        subtree(&workspace.join(".state/linked/new")),
        subtree(&workspace.join(".state/file")),
        exact(&workspace.join(".state/file/beneath")),
    ] {
        let prepared = prepare_write_grants(&grant(rule.clone()), &workspace);
        assert!(
            matches!(prepared, Err(Error::WritePath { .. })),
            "{rule}: {prepared:?}"
        );
    }
    assert_eq!(
        fs::read_dir(&outside).expect("list the target").count(),
        0,
        "nothing may be created through the link"
    );
}

/// With nobody checking after the child ends, a deny that no mount can
/// hold refuses the plan when a writable mount reaches it.
#[test]
fn refuse_mode_refuses_a_deny_no_mount_can_hold() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir_all(workspace.join("app")).expect("the workspace");
    fs::create_dir_all(&outside).expect("the outside directory");
    fs::write(workspace.join("app/.env"), b"").expect("an existing match");
    symlink(outside.join("absent"), outside.join("dangling.env")).expect("a dangling link");

    for (denied, wording) in [
        (exact(&workspace.join("Cargo.lock")), "does not exist"),
        (subtree(&workspace.join("secrets")), "does not exist"),
        (format!("{}/**/.env", workspace.display()), "wildcard"),
        (format!("{}/*.env", outside.display()), "dangling link"),
        (exact(&outside.join("dangling.env")), "dangling link"),
        (subtree(&outside.join("dangling.env")), "dangling link"),
    ] {
        let modify = [subtree(&workspace), deny(&denied)];
        let (error, plan) = refused(&modify, Unmountable::Refuse);
        assert!(
            matches!(&error, Error::Deny { rule, reason } if *rule == denied
                && reason.contains(wording)),
            "{denied}: {error:?}"
        );
        assert_eq!(
            plan.args(),
            START,
            "a refused clause leaves the plan as it was"
        );

        // The other mode lists the same deny with the same reason.
        let rules = Rules::expand(&modify, None).expect("expand the rules");
        let deferred = Plan::render_only()
            .rules(&rules, Unmountable::Defer)
            .expect("mount what exists");
        let listed: Vec<_> = deferred
            .denies
            .iter()
            .map(|deny| (&deny.rule, &deny.reason))
            .collect();
        assert!(
            matches!(&error, Error::Deny { rule, reason } if listed == [(rule, reason)]),
            "{denied}: {error:?}, {deferred:?}"
        );
    }
    assert!(!workspace.join("Cargo.lock").exists() && !workspace.join("secrets").exists());
}

/// A writable root that is one existing file can be written but cannot
/// create a name, so a wildcard deny beside it has nothing to hold. One
/// that is itself a denied name, or shares its file with another name,
/// could be the denied file.
#[test]
fn refuse_mode_allows_an_exact_file_grant_beside_a_wildcard_deny() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let state = workspace.join("state");
    let (database, secret) = (state.join("data.db"), workspace.join("app/.env"));
    fs::create_dir_all(&state).expect("the state directory");
    fs::create_dir_all(workspace.join("app")).expect("the directory of the denied file");
    fs::write(&database, b"db").expect("the granted file");
    fs::write(&secret, b"secret").expect("the denied file");
    let wildcard = format!("{}/**/.env", workspace.display());
    let with = |grant: String| [grant, deny(&wildcard)];

    let (plan, _) = mounted(&with(exact(&database)), Unmountable::Refuse);
    let (database_text, secret_text) = (exact(&database), exact(&secret));
    assert_eq!(
        added(&plan),
        [
            "--bind",
            &database_text,
            &database_text,
            "--ro-bind",
            &secret_text,
            &secret_text
        ]
    );

    for (case, grant) in [
        ("a directory under the deny's prefix", subtree(&state)),
        ("the denied file itself", exact(&secret)),
    ] {
        let (error, _) = refused(&with(grant), Unmountable::Refuse);
        assert!(
            matches!(&error, Error::Deny { rule, .. } if *rule == wildcard),
            "{case}: {error:?}"
        );
    }

    // A hard link gives the granted file a second name. Matching its path
    // cannot show that the other name is not a denied one.
    fs::remove_file(&database).expect("remove the granted file");
    fs::hard_link(&secret, &database).expect("link the grant to the denied file");
    let (error, _) = refused(&with(exact(&database)), Unmountable::Refuse);
    assert!(
        matches!(&error, Error::Deny { rule, .. } if *rule == wildcard),
        "a hard-linked grant: {error:?}"
    );
}

/// A deny that names nothing under a writable mount needs no mount, and an
/// absent one is not an error.
#[test]
fn refuse_mode_allows_an_absent_deny_no_writable_mount_reaches() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir_all(&workspace).expect("the workspace");
    fs::create_dir_all(&outside).expect("the outside directory");
    let modify = [
        subtree(&workspace),
        deny(&subtree(&outside.join("absent"))),
        deny(&exact(&outside.join("absent.lock"))),
        deny(&format!("{}/*.env", outside.display())),
    ];

    let (plan, _) = mounted(&modify, Unmountable::Refuse);

    let workspace = exact(&workspace);
    assert_eq!(added(&plan), ["--bind", &workspace, &workspace]);

    // It needs no mount, so the other mode has nothing to report either.
    let rules = Rules::expand(&modify, None).expect("expand the rules");
    let deferred = Plan::render_only()
        .rules(&rules, Unmountable::Defer)
        .expect("mount what exists");
    assert!(deferred.denies.is_empty(), "{deferred:?}");
}

/// Nothing can exist beneath a regular file. A deny there is answered as one
/// for an absent path, if it spells the file's own path: accepted when no
/// writable mount could turn the file into a directory, refused or listed
/// when one could. Any other spelling cannot be inspected and stays refused
/// or listed for that.
#[test]
fn a_deny_beneath_a_regular_file_is_answered_as_an_absent_one() {
    enum Answer {
        Accepted,
        Unheld,
        NotInspected,
    }
    use Answer::{Accepted, NotInspected, Unheld};

    let (_dir, root) = root();
    let (workspace, outside) = (root.join("workspace"), root.join("outside"));
    for dir in [&workspace, &outside] {
        fs::create_dir(dir).expect("a directory");
        fs::write(dir.join("file"), b"").expect("a file");
    }
    let link = |target: PathBuf, name: PathBuf| symlink(target, name).expect("a link");
    link(workspace.join("file"), workspace.join("to-inside"));
    link(outside.join("file"), workspace.join("to-outside"));
    link(workspace.join("file/x"), outside.join("through-a-file"));
    let writable = subtree(&workspace);
    let only_the_file = exact(&workspace.join("file"));

    for (allow, path, answer) in [
        (&writable, outside.join("file/x"), Accepted),
        (&writable, outside.join("file/x/y"), Accepted),
        (&writable, workspace.join("file/x"), Unheld),
        (&writable, workspace.join("file/x/y"), Unheld),
        // A bound file cannot be replaced from inside.
        (&only_the_file, workspace.join("file/x"), Accepted),
        (&writable, workspace.join("to-inside/x"), NotInspected),
        (&writable, workspace.join("to-outside/x"), NotInspected),
        (&writable, outside.join("through-a-file/x"), NotInspected),
        (&writable, outside.join("file/../x"), NotInspected),
    ] {
        for denied in [exact(&path), subtree(&path)] {
            let modify = [allow.clone(), deny(&denied)];
            let rules = Rules::expand(&modify, None).expect("expand the rules");
            let deferred = Plan::render_only()
                .rules(&rules, Unmountable::Defer)
                .expect("mount what exists")
                .denies;
            let reasons: Vec<_> = deferred.iter().map(|deny| deny.reason.as_str()).collect();
            if matches!(answer, Accepted) {
                assert!(reasons.is_empty(), "{denied}: {reasons:?}");
                let (plan, _) = mounted(&modify, Unmountable::Refuse);
                let bound = allow.trim_end_matches("/**");
                assert_eq!(added(&plan), ["--bind", bound, bound], "{denied}");
                continue;
            }
            let (error, plan) = refused(&modify, Unmountable::Refuse);
            assert_eq!(plan.args(), START, "{denied}");
            let [reason] = reasons[..] else {
                panic!("{denied}: one deny is listed: {reasons:?}");
            };
            match (&answer, &error) {
                (
                    Unheld,
                    Error::Deny {
                        reason: refused, ..
                    },
                ) => {
                    assert_eq!(reason, refused, "{denied}");
                    assert!(reason.contains("does not exist"), "{denied}: {reason}");
                }
                (NotInspected, Error::Io { .. }) => {
                    assert!(reason.contains("cannot inspect"), "{denied}: {reason}");
                }
                _ => panic!("{denied}: {error:?}"),
            }
        }
    }
}

/// A name in a writable directory can be replaced, so a deny whose path runs
/// through one is refused or listed even where it leads outside now. A path
/// whose every name is looked up in directories that are not writable is
/// settled, links included.
#[test]
fn a_deny_whose_path_runs_through_a_writable_directory_is_not_held() {
    let (_dir, root) = root();
    let (workspace, outside) = (root.join("workspace"), root.join("outside"));
    for dir in [workspace.join("dir"), outside.join("dir")] {
        fs::create_dir_all(dir).expect("a directory");
    }
    let link = |target: PathBuf, name: PathBuf| symlink(target, name).expect("a link");
    link(outside.join("dir"), workspace.join("out"));
    link(workspace.join("out"), outside.join("chain"));
    link(PathBuf::from("../workspace/out"), outside.join("relative"));
    link(workspace.clone(), outside.join("in"));
    link(workspace.join("absent"), outside.join("dangling"));
    link(outside.join("dir"), outside.join("settled"));

    for (directory, held) in [
        (workspace.join("out"), false),
        // The middle link of a chain lies in the writable directory.
        (outside.join("chain"), false),
        (outside.join("relative"), false),
        // A plain directory there can become a link, which moves the `..`.
        (workspace.join("dir/../../outside/dir"), false),
        // These lead into the writable directory.
        (outside.join("in"), false),
        (outside.join("dangling"), false),
        (outside.join("settled"), true),
        (outside.join("settled/../dir"), true),
        (outside.join("dir"), true),
        (outside.join("absent"), true),
    ] {
        for (denied, wording) in [
            (exact(&directory.join("x")), "does not exist"),
            (subtree(&directory.join("x")), "does not exist"),
            (format!("{}/*.env", directory.display()), "wildcard"),
            (format!("{}/**/.env", directory.display()), "wildcard"),
        ] {
            let modify = [subtree(&workspace), deny(&denied)];
            let rules = Rules::expand(&modify, None).expect("expand the rules");
            let listed = Plan::render_only()
                .rules(&rules, Unmountable::Defer)
                .expect("mount what exists")
                .denies;
            if held {
                assert!(listed.is_empty(), "{denied}: {listed:?}");
                let (plan, _) = mounted(&modify, Unmountable::Refuse);
                let bound = exact(&workspace);
                assert_eq!(added(&plan), ["--bind", &bound, &bound], "{denied}");
                continue;
            }
            let (error, plan) = refused(&modify, Unmountable::Refuse);
            assert_eq!(plan.args(), START, "{denied}");
            let [deny] = listed.as_slice() else {
                panic!("{denied}: one deny is listed: {listed:?}");
            };
            assert!(
                matches!(&error, Error::Deny { rule, reason } if *rule == denied
                    && *reason == deny.reason && reason.contains(wording)),
                "{denied}: {error:?}, {deny:?}"
            );
        }
    }
}

/// Only a directory holds names. A path that runs through a link beside a
/// writable file is settled, and where nothing is writable every path is.
#[test]
fn a_link_beside_a_writable_file_does_not_unsettle_a_deny() {
    let (_dir, root) = root();
    fs::create_dir(root.join("dir")).expect("a directory");
    fs::write(root.join("file"), b"").expect("a file");
    symlink(root.join("dir"), root.join("link")).expect("a link");
    symlink(root.join("loop"), root.join("loop")).expect("a link to itself");
    let link = root.join("link");
    let denied = [exact(&link.join("x")), format!("{}/*.env", link.display())];

    for denied in &denied {
        let (plan, _) = mounted(
            &[exact(&root.join("file")), deny(denied)],
            Unmountable::Refuse,
        );
        assert_eq!(added(&plan)[1], exact(&root.join("file")), "{denied}");
    }
    let through_the_loop = format!("{}/*.env", root.join("loop").display());
    let (plan, _) = mounted(&[deny(&through_the_loop)], Unmountable::Refuse);
    assert!(added(&plan).is_empty());

    // Beside a writable directory, what cannot be followed is not settled.
    let elsewhere = root.join("dir");
    let (error, _) = refused(
        &[subtree(&elsewhere), deny(&through_the_loop)],
        Unmountable::Refuse,
    );
    assert!(matches!(error, Error::Deny { .. }), "{error:?}");
}

/// A re-allow that a later deny covers is never bound, so it is not writable
/// and does not stand between an absent or wildcard deny and the plan.
#[test]
fn a_shadowed_reallow_is_not_a_writable_root() {
    let (_dir, root) = root();
    let state = root.join("workspace/.state");
    let shadowed = state.join("shadowed");
    fs::create_dir_all(&shadowed).expect("the shadowed directory");
    let denies = [
        deny(&exact(&shadowed.join("absent"))),
        deny(&format!("{}/*.key", shadowed.display())),
    ];

    for absent_or_wildcard in &denies {
        let modify = [
            deny(&subtree(&state)),
            subtree(&shadowed),
            deny(&subtree(&shadowed)),
            absent_or_wildcard.clone(),
        ];
        let rules = Rules::expand(&modify, None).expect("expand the rules");
        assert!(rules.writable_roots().is_empty(), "{modify:?}");
        let mut plan = Plan::render_only();
        mount_all(&mut plan, &rules);
        assert!(!added(&plan).contains(&"--bind"), "{:?}", added(&plan));
    }

    // With another writable mount over it, the same deny is still refused.
    let workspace = root.join("workspace");
    for absent_or_wildcard in &denies {
        let modify = [
            subtree(&workspace),
            deny(&subtree(&state)),
            subtree(&shadowed),
            deny(&subtree(&shadowed)),
            absent_or_wildcard.clone(),
        ];
        let rules = Rules::expand(&modify, None).expect("expand the rules");
        assert_eq!(rules.writable_roots(), std::slice::from_ref(&workspace));
        let (error, plan) = refused(&modify, Unmountable::Refuse);
        assert!(matches!(error, Error::Deny { .. }), "{error:?}");
        assert!(added(&plan).is_empty());

        // So it is by a writable bind the caller wrote itself.
        let mut plan = Plan::render_only();
        let text = exact(&workspace);
        let raw = ["--bind", text.as_str(), text.as_str()];
        plan.raw(raw);
        let modify = &modify[1..];
        let rules = Rules::expand(modify, None).expect("expand the rules");
        let result = plan.rules(&rules, Unmountable::Refuse);
        assert!(matches!(result, Err(Error::Deny { .. })), "{result:?}");
        assert_eq!(added(&plan), raw);
    }
}

/// A caller that compares the expansion after the child ends gets the same
/// mounts for what exists, and the matches to compare with.
#[test]
fn defer_mode_mounts_what_exists_and_gives_the_expansion_to_compare() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let existing = workspace.join("app/.env");
    fs::create_dir_all(workspace.join("app")).expect("the workspace");
    fs::write(&existing, b"").expect("an existing match");
    symlink(workspace.join("absent"), workspace.join("dangling")).expect("a dangling link");
    let wildcard = format!("{}/**/.env", workspace.display());
    let modify = [
        subtree(&workspace),
        deny(&wildcard),
        deny(&exact(&workspace.join("Cargo.lock"))),
        deny(&exact(&workspace.join("dangling"))),
    ];

    let rules = Rules::expand(&modify, None).expect("expand the rules");
    let mut plan = Plan::render_only();
    let unmounted = plan
        .rules(&rules, Unmountable::Defer)
        .expect("mount what exists");
    let listed: Vec<_> = unmounted
        .denies
        .iter()
        .map(|deny| deny.rule.as_str())
        .collect();
    let denied: Vec<_> = modify[1..].iter().map(|rule| &rule[1..]).collect();
    assert_eq!(listed, denied);
    assert!(unmounted.grants.is_empty(), "{unmounted:?}");

    let (workspace_text, app, existing_text) = (
        exact(&workspace),
        exact(&workspace.join("app")),
        exact(&existing),
    );
    assert_eq!(
        added(&plan),
        [
            "--bind",
            &workspace_text,
            &workspace_text,
            "--bind",
            &app,
            &app,
            "--ro-bind",
            &existing_text,
            &existing_text
        ]
    );
    assert_eq!(rules.writable_roots(), std::slice::from_ref(&workspace));
    let matched: Vec<_> = rules.expansion()[wildcard.as_str()]
        .iter()
        .map(|found| found.entry.clone())
        .collect();
    assert_eq!(matched, [existing]);

    // A name created afterwards is a new match in a second expansion.
    fs::write(workspace.join(".env"), b"").expect("a later match");
    let later = Rules::expand(&modify, None).expect("expand again");
    assert_ne!(later.expansion(), rules.expansion());
}

#[test]
fn a_deferred_deny_that_cannot_be_inspected_is_listed_with_the_systems_cause() {
    let (_dir, root) = root();
    symlink(root.join("loop"), root.join("loop")).expect("a link to itself");
    let modify = [deny(&exact(&root.join("loop/beneath")))];
    let rules = Rules::expand(&modify, None).expect("expand the rules");
    let cause = fs::symlink_metadata(root.join("loop/beneath"))
        .expect_err("a path through a loop")
        .to_string();

    let unmounted = Plan::render_only()
        .rules(&rules, Unmountable::Defer)
        .expect("defer the deny");

    let [deny] = unmounted.denies.as_slice() else {
        panic!("one deny: {unmounted:?}");
    };
    assert!(deny.reason.ends_with(&cause), "{deny}");
}

#[test]
fn a_positive_rule_with_nothing_to_mount_is_refused() {
    let (_dir, root) = root();
    fs::create_dir_all(root.join("workspace")).expect("the workspace");
    symlink(root.join("absent"), root.join("workspace/dangling.txt")).expect("a dangling link");

    let (absent, _) = refused(&[subtree(&root.join("absent"))], Unmountable::Refuse);
    let (unmatched, _) = refused(
        &[format!("{}/workspace/*.md", root.display())],
        Unmountable::Refuse,
    );
    let (dangling, plan) = refused(
        &[format!("{}/workspace/*.txt", root.display())],
        Unmountable::Refuse,
    );

    assert!(matches!(absent, Error::Unresolved { .. }), "{absent:?}");
    assert!(matches!(unmatched, Error::NoMount { .. }), "{unmatched:?}");
    assert!(matches!(dangling, Error::NoMount { .. }), "{dangling:?}");
    assert_eq!(plan.args(), START);
}

/// A rule the caller scoped to a root must be its own physical path
/// beneath that root, and so must everything it mounts.
#[test]
fn a_scoped_rule_a_link_redirects_is_refused() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir_all(workspace.join("real")).expect("the workspace");
    fs::create_dir_all(outside.join("inner")).expect("the outside directory");
    symlink(&outside, workspace.join("linked")).expect("a link out of the root");
    symlink(outside.join("inner"), workspace.join("real/inner")).expect("a link inside a match");

    let through_link = [subtree(&workspace.join("linked"))];
    let outside_root = [subtree(&outside)];
    let matches_link = [format!("{}/real/*", workspace.display())];
    let kept = [subtree(&workspace.join("real"))];
    let scoped = |rules: &[String]| {
        Rules::expand(
            rules,
            Some(WriteScope {
                root: &workspace,
                rules,
            }),
        )
        .and_then(|rules| {
            let mut plan = Plan::render_only();
            plan.rules(&rules, Unmountable::Refuse).map(|_| ())
        })
    };

    for rules in [&through_link, &outside_root, &matches_link] {
        let result = scoped(rules);
        assert!(
            matches!(result, Err(Error::Scope { .. })),
            "{rules:?}: {result:?}"
        );
    }
    scoped(&kept).expect("a rule that keeps its place");
    // Unscoped, the same rule is mounted where it resolves.
    let (plan, _) = mounted(&through_link, Unmountable::Refuse);
    let outside = exact(&outside);
    assert_eq!(added(&plan), ["--bind", &outside, &outside]);
}

#[test]
fn a_mask_puts_the_stand_in_over_a_directory_and_dev_null_over_a_file() {
    let (_dir, root) = root();
    let (sentinel, target, file) = (root.join("empty"), root.join("home"), root.join("token"));
    fs::create_dir_all(target.join("inner")).expect("the masked directory");
    fs::create_dir(&sentinel).expect("the stand-in");
    fs::write(&file, b"secret\n").expect("the masked file");
    fs::write(target.join("inner/key"), b"secret\n").expect("a file inside the directory");
    let mask = Mask {
        sentinel: sentinel.clone(),
        targets: vec![target.clone()],
        files: vec![file.clone(), root.join("absent"), target.join("inner/key")],
    };

    let mut plan = Plan::render_only();
    plan.mask(&mask, &Mounts::parse(b"")).expect("mask");

    let (sentinel, target, file) = (exact(&sentinel), exact(&target), exact(&file));
    assert_eq!(
        added(&plan),
        [
            "--ro-bind",
            &sentinel,
            &target,
            "--dev-bind",
            "/dev/null",
            &file
        ]
    );
}

#[test]
fn a_mask_the_child_could_get_around_is_refused() {
    let (_dir, root) = root();
    let (sentinel, target, file) = (root.join("empty"), root.join("home"), root.join("token"));
    fs::create_dir_all(target.join("inner")).expect("the masked directory");
    fs::create_dir(&sentinel).expect("the stand-in");
    fs::write(&file, b"secret\n").expect("the masked file");
    symlink(&target, root.join("view")).expect("a second name for the directory");
    let mask = |sentinel: &Path, targets: &[&Path], files: &[&Path]| Mask {
        sentinel: sentinel.to_path_buf(),
        targets: targets.iter().map(|path| path.to_path_buf()).collect(),
        files: files.iter().map(|path| path.to_path_buf()).collect(),
    };
    let none = Mounts::parse(b"");
    // A table in which the masked directory's filesystem is mounted a
    // second time: the same directory shows at `view`.
    let twice = Mounts::parse(
        format!(
            "30 1 8:1 / {root} rw - ext4 /dev/a rw\n\
             31 30 8:1 /home {root}/view rw - ext4 /dev/a rw\n",
            root = table_text(&root)
        )
        .as_bytes(),
    );

    let cases: [(&str, Mask, &Mounts, &[&str]); 6] = [
        (
            "the stand-in is inside the target",
            mask(&target.join("inner"), &[&target], &[]),
            &none,
            &[],
        ),
        (
            "the target is inside the stand-in",
            mask(&target, &[&target.join("inner")], &[]),
            &none,
            &[],
        ),
        (
            "the target is a file",
            mask(&sentinel, &[&file], &[]),
            &none,
            &[],
        ),
        (
            "the file is a directory",
            mask(&sentinel, &[], &[&target]),
            &none,
            &[],
        ),
        (
            "the plan binds the target somewhere else",
            mask(&sentinel, &[&target], &[]),
            &none,
            &["--bind", target.to_str().expect("UTF-8"), "/elsewhere"],
        ),
        (
            "the host mounts the target somewhere else",
            mask(&sentinel, &[&target], &[]),
            &twice,
            &[],
        ),
    ];
    for (case, mask, mounts, raw) in cases {
        let mut plan = Plan::render_only();
        plan.raw(raw.iter().copied());
        let result = plan.mask(&mask, mounts);
        assert!(
            matches!(result, Err(Error::Mask { .. })),
            "{case}: {result:?}"
        );
        assert_eq!(added(&plan), raw, "{case}: the plan is as it was");
    }

    let mut plan = Plan::render_only();
    let absent = plan.mask(&mask(&root.join("absent"), &[&target], &[]), &none);
    assert!(
        matches!(absent, Err(Error::Unresolved { .. })),
        "{absent:?}"
    );
}

#[test]
fn a_hide_empties_what_it_is_given_and_refuses_to_hide_what_the_plan_grants() {
    let (_dir, root) = root();
    let (home, cache, token) = (root.join("home"), root.join("cache"), root.join("token"));
    fs::create_dir_all(home.join("project")).expect("the directories");
    fs::create_dir(&cache).expect("a directory to hide");
    fs::write(&token, b"secret\n").expect("a file to hide");
    let none = Mounts::parse(b"");

    let mut plan = Plan::render_only();
    let (absent, gone) = (root.join("absent"), root.join("gone/file"));
    let skipped = plan
        .hide(
            &[token.clone(), absent.clone(), cache.clone(), gone.clone()],
            &none,
        )
        .expect("hide");
    assert_eq!(skipped, [absent, gone]);

    let (cache_text, token_text) = (exact(&cache), exact(&token));
    assert_eq!(
        added(&plan),
        [
            "--tmpfs",
            &cache_text,
            "--ro-bind",
            "/dev/null",
            &token_text
        ]
    );

    let project = exact(&home.join("project"));
    let grant = ["--bind", project.as_str(), project.as_str()];
    let mut granted = Plan::render_only();
    granted.raw(grant);
    let inside = granted.hide(std::slice::from_ref(&home), &none);
    assert!(matches!(inside, Err(Error::Mask { .. })), "{inside:?}");
    assert_eq!(added(&granted), grant);

    let mut aliased = Plan::render_only();
    aliased.raw(["--ro-bind", cache_text.as_str(), "/elsewhere"]);
    let reached = aliased.hide(&[cache], &none);
    assert!(matches!(reached, Err(Error::Mask { .. })), "{reached:?}");
}

/// Neither an empty filesystem nor `/dev/null` can stand in for a named pipe.
#[test]
fn a_hide_refuses_what_is_neither_a_directory_nor_a_file() {
    let (_dir, root) = root();
    let (cache, pipe) = (root.join("cache"), root.join("pipe"));
    fs::create_dir(&cache).expect("a directory to hide");
    let made = Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("run mkfifo");
    assert!(made.success(), "mkfifo: {made}");

    let mut plan = Plan::render_only();
    let refused = plan.hide(&[cache, pipe.clone()], &Mounts::parse(b""));

    assert!(
        matches!(&refused, Err(Error::Mask { path, .. }) if *path == pipe),
        "{refused:?}"
    );
    assert!(added(&plan).is_empty(), "a refused hide adds nothing");
}

/// The stand-in is read-only, so Bubblewrap could not create a mount point
/// for a directory beneath one it already covers.
#[test]
fn a_mask_mounts_only_the_topmost_of_nested_directories() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    let (inner, deep) = (home.join("inner"), home.join("inner/deep"));
    let beside = root.join("home-old");
    for directory in [&sentinel, &deep, &beside] {
        fs::create_dir_all(directory).expect("a directory");
    }
    symlink(&inner, root.join("view")).expect("a second spelling of a covered directory");
    let (sentinel_text, home_text, beside_text) = (exact(&sentinel), exact(&home), exact(&beside));

    for targets in [
        vec![home.clone(), beside.clone(), inner.clone(), deep.clone()],
        vec![deep.clone(), beside.clone(), inner.clone(), home.clone()],
        vec![
            inner.clone(),
            beside.clone(),
            home.clone(),
            home.clone(),
            root.join("view"),
        ],
    ] {
        let mask = Mask {
            sentinel: sentinel.clone(),
            targets: targets.clone(),
            files: Vec::new(),
        };
        let mut plan = Plan::render_only();
        plan.mask(&mask, &Mounts::parse(b"")).expect("mask");

        assert_eq!(added(&plan).len(), 6, "{targets:?}: {:?}", added(&plan));
        for target in [&home_text, &beside_text] {
            assert!(
                added(&plan)
                    .chunks(3)
                    .any(|mount| mount == ["--ro-bind", &sentinel_text, target]),
                "{targets:?}: {:?}",
                added(&plan)
            );
        }
    }
}

/// A directory another one covers is still checked like any other.
#[test]
fn a_mask_refuses_a_covered_directory_that_is_not_one() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    fs::create_dir(&sentinel).expect("the stand-in");
    fs::create_dir(&home).expect("the masked directory");
    fs::write(home.join("key"), b"secret\n").expect("a file inside it");

    for name in ["key", "absent"] {
        let inside = home.join(name);
        for targets in [[&home, &inside], [&inside, &home]] {
            let mut plan = Plan::render_only();
            let result = plan.mask(
                &Mask {
                    sentinel: sentinel.clone(),
                    targets: targets.iter().map(|&path| path.clone()).collect(),
                    files: Vec::new(),
                },
                &Mounts::parse(b""),
            );
            assert!(
                matches!(result, Err(Error::Mask { .. } | Error::Unresolved { .. })),
                "{targets:?}: {result:?}"
            );
            assert!(added(&plan).is_empty(), "{targets:?}");
        }
    }
}

/// A hidden directory is a writable empty filesystem, so a mount beneath it
/// would be created there and would name what was hidden.
#[test]
fn a_hide_mounts_nothing_beneath_a_hidden_directory() {
    let (_dir, root) = root();
    let (config, beside) = (root.join("config"), root.join("config-old"));
    let (inner, token) = (config.join("inner"), config.join("token"));
    let deep = inner.join("deep");
    fs::create_dir_all(&inner).expect("the directories");
    fs::create_dir(&beside).expect("a directory beside them");
    fs::write(&token, b"secret\n").expect("a file inside");
    fs::write(&deep, b"secret\n").expect("a file further inside");
    let (config_text, beside_text) = (exact(&config), exact(&beside));
    let none = Mounts::parse(b"");

    for paths in [
        [&config, &inner, &beside, &token, &deep],
        [&deep, &token, &inner, &beside, &config],
        [&config, &beside, &token, &config, &inner],
    ] {
        let mut plan = Plan::render_only();
        let skipped = plan.hide(&paths.map(Clone::clone), &none).expect("hide");
        assert_eq!(
            added(&plan),
            ["--tmpfs", &config_text, "--tmpfs", &beside_text],
            "{paths:?}"
        );
        assert!(skipped.is_empty(), "{skipped:?}");
    }

    // A grant inside a covered directory still refuses the plan.
    let grant_text = exact(&inner.join("deep"));
    let grant = ["--bind", grant_text.as_str(), grant_text.as_str()];
    for directories in [[&config, &inner], [&inner, &config]] {
        let mut plan = Plan::render_only();
        plan.raw(grant);
        let result = plan.hide(&directories.map(Clone::clone), &none);
        assert!(matches!(result, Err(Error::Mask { .. })), "{result:?}");
        assert_eq!(added(&plan), grant);
    }
}

/// The host view's own top-level binds are not a caller's grant: hiding
/// such a directory succeeds unless the caller granted a path at or
/// inside it.
#[cfg(target_os = "linux")]
#[test]
fn a_hide_on_the_host_view_succeeds_unless_the_plan_grants_inside_it() {
    let none = Mounts::parse(b"");
    // The host view requires a root-owned `/`; a host without one has no
    // host view to hide from.
    let host_view = Plan::host_readonly(Wrapper::Host);
    if matches!(host_view, Err(Error::HostRoot { .. })) {
        assert!(
            std::env::var_os("CW_SANDBOX_REQUIRE_BWRAP").is_none_or(|value| value != "1"),
            "CW_SANDBOX_REQUIRE_BWRAP=1 requires a host view: {host_view:?}"
        );
        use std::io::Write as _;
        writeln!(
            std::io::stderr(),
            "SKIP: a_hide_on_the_host_view_succeeds_unless_the_plan_grants_inside_it"
        )
        .expect("report the skip");
        return;
    }
    let host = host_view.expect("the host view");
    let target = ["/opt", "/srv", "/home", "/var", "/root"]
        .iter()
        .map(PathBuf::from)
        .filter(|path| !path.is_symlink())
        .filter_map(|path| {
            let canonical = path.canonicalize().ok()?;
            let text = path.to_str()?;
            host.args()
                .windows(3)
                .any(|triple| triple == ["--ro-bind", text, text])
                .then_some(canonical)
        })
        .next()
        .expect("a top-level host directory");
    let target_text = exact(&target);

    let mut plan = Plan::host_readonly(Wrapper::Host).expect("the host view");
    let before = plan.args().len();
    plan.hide(std::slice::from_ref(&target), &none)
        .expect("hide an ungranted top-level directory");
    assert_eq!(plan.args()[before..], ["--tmpfs", target_text.as_str()]);

    let inside = exact(&target.join("cw-granted-inside"));
    let grant = ["--bind", inside.as_str(), inside.as_str()];
    let mut granted = Plan::host_readonly(Wrapper::Host).expect("the host view");
    granted.raw(grant);
    let refused = granted.hide(std::slice::from_ref(&target), &none);
    assert!(
        matches!(&refused, Err(Error::Mask { path, .. }) if *path == target),
        "{refused:?}"
    );
    assert_eq!(
        granted.args()[granted.args().len() - 3..],
        grant,
        "a refused hide leaves the plan as it was"
    );

    let at = ["--ro-bind", target_text.as_str(), target_text.as_str()];
    let mut granted_at = Plan::host_readonly(Wrapper::Host).expect("the host view");
    granted_at.raw(at);
    let refused = granted_at.hide(std::slice::from_ref(&target), &none);
    assert!(
        matches!(&refused, Err(Error::Mask { path, .. }) if *path == target),
        "{refused:?}"
    );
}

/// A second bind of a directory does not carry the mounts made over the
/// first, so each is written again beneath the second.
#[test]
fn an_alias_repeats_the_plans_mounts_beneath_it() {
    let mut plan = Plan::render_only();
    plan.raw([
        "--bind",
        "/cw-golden/user",
        "/cw-golden/user",
        "--bind",
        "/cw-golden/user/workspace",
        "/cw-golden/user/workspace",
        "--ro-bind",
        "/cw-golden/user/workspace/.state",
        "/cw-golden/user/workspace/.state",
        "--ro-bind",
        "/opt/tools",
        "/opt/tools",
        "--ro-bind",
        "/opt/other",
        "/somewhere/else",
    ]);
    let before = plan.args().len();

    plan.alias(&[(
        PathBuf::from("/cw-golden/user/workspace"),
        PathBuf::from("/build"),
    )])
    .expect("alias");

    assert_eq!(
        plan.args()[before..],
        [
            "--dir",
            "/build",
            "--bind",
            "/cw-golden/user/workspace",
            "/build",
            // The bind of a parent, cut down to the aliased directory.
            "--bind",
            "/cw-golden/user/workspace",
            "/build",
            "--bind",
            "/cw-golden/user/workspace",
            "/build",
            "--ro-bind",
            "/cw-golden/user/workspace/.state",
            "/build/.state",
        ]
    );
}

#[test]
fn a_runtime_table_binds_what_exists_and_keeps_a_link_a_link() {
    let (_dir, root) = root();
    let (lib, bin, resolver, cert) = (
        root.join("lib"),
        root.join("bin"),
        root.join("resolv.conf"),
        root.join("cert.pem"),
    );
    fs::create_dir(&lib).expect("a runtime directory");
    symlink("lib", &bin).expect("a runtime directory that is a link");
    fs::write(&resolver, b"").expect("a runtime file");
    fs::write(lib.join("libc.so"), b"").expect("a file under a bound directory");
    fs::write(&cert, b"").expect("a readable path");

    let mut plan = Plan::empty_root(Wrapper::Host, Network::None);
    let before = plan.args().len();
    plan.runtime(
        &[
            lib.clone(),
            bin.clone(),
            root.join("absent"),
            PathBuf::from("/dev/shm"),
        ],
        &[
            resolver.clone(),
            lib.join("libc.so"),
            root.join("absent.conf"),
            PathBuf::from("/dev/null"),
        ],
        &[
            cert.clone(),
            lib.join("libc.so"),
            root.join("absent.pem"),
            PathBuf::from("/dev/null"),
        ],
    )
    .expect("the runtime table");

    let (lib, bin, resolver, cert) = (exact(&lib), exact(&bin), exact(&resolver), exact(&cert));
    assert_eq!(
        plan.args()[before..],
        [
            "--ro-bind",
            &lib,
            &lib,
            "--symlink",
            "lib",
            &bin,
            "--ro-bind",
            &resolver,
            &resolver,
            "--ro-bind",
            &cert,
            &cert
        ]
    );
}

/// An open directory is mounted in place of the path that named it, and
/// the plan says which object that is.
#[test]
fn a_descriptor_replaces_the_writable_bind_of_its_destination() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("the workspace");
    let text = exact(&workspace);
    let opened = Arc::new(fs::File::open(&workspace).expect("open the workspace"));
    let metadata = fs::metadata(&workspace).expect("inspect the workspace");

    let mut plan = Plan::render_only();
    plan.raw(["--bind", text.as_str(), text.as_str()]);
    plan.bind_by_descriptor(vec![Authority {
        destination: workspace.clone(),
        source: opened.clone(),
    }])
    .expect("bind by descriptor");

    let [evidence] = plan.evidence() else {
        panic!("one authority, one evidence: {:?}", plan.evidence());
    };
    assert!(evidence.source_fd >= 3);
    assert_eq!(
        added(&plan),
        ["--bind-fd", &evidence.source_fd.to_string(), &text]
    );
    assert_eq!(evidence.destination, workspace);
    assert_eq!(
        (evidence.device, evidence.inode),
        (metadata.dev(), metadata.ino())
    );

    // An authority nothing would use is refused, and the plan is as it was.
    let mut unbound = Plan::render_only();
    unbound.raw(["--ro-bind", text.as_str(), text.as_str()]);
    let refused = unbound.bind_by_descriptor(vec![Authority {
        destination: workspace.clone(),
        source: opened,
    }]);
    assert!(
        matches!(&refused, Err(Error::NoBind { destination }) if *destination == workspace),
        "{refused:?}"
    );
    assert_eq!(added(&unbound), ["--ro-bind", &text, &text]);
    assert_eq!(unbound.evidence(), []);
}

/// A bind of the authority's path at another place is that object too.
#[test]
fn a_descriptor_replaces_the_alias_of_its_destination() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("the workspace");
    let text = exact(&workspace);
    let opened = Arc::new(fs::File::open(&workspace).expect("open the workspace"));

    let mut plan = Plan::render_only();
    plan.raw(["--bind", text.as_str(), text.as_str()]);
    plan.alias(&[(workspace.clone(), PathBuf::from("/view"))])
        .expect("alias");
    plan.bind_by_descriptor(vec![Authority {
        destination: workspace,
        source: opened,
    }])
    .expect("bind by descriptor");

    let args = added(&plan);
    let numbers = [args[1], args[6], args[9]];
    assert_eq!(
        args,
        [
            "--bind-fd",
            numbers[0],
            &text,
            "--dir",
            "/view",
            "--bind-fd",
            numbers[1],
            "/view",
            "--bind-fd",
            numbers[2],
            "/view",
        ]
    );
    let distinct: std::collections::BTreeSet<_> = numbers.iter().collect();
    assert_eq!(distinct.len(), numbers.len(), "{args:?}");
}

/// A read-only bind of the authority's path over itself is that object too,
/// and stays read-only.
#[test]
fn a_descriptor_replaces_a_read_only_bind_of_its_destination() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("the workspace");
    let text = exact(&workspace);
    let opened = Arc::new(fs::File::open(&workspace).expect("open the workspace"));

    let mut plan = Plan::render_only();
    plan.raw(["--bind", &text, &text, "--ro-bind", &text, &text]);
    plan.bind_by_descriptor(vec![Authority {
        destination: workspace,
        source: opened,
    }])
    .expect("bind by descriptor");

    let args = added(&plan);
    let (first, second) = (args[1], args[4]);
    assert_eq!(
        args,
        ["--bind-fd", first, &text, "--ro-bind-fd", second, &text]
    );
    assert_ne!(first, second, "each mount has its own descriptor");
}

/// An alias spells its destination one way, so a descriptor held there
/// replaces every bind at it.
#[test]
fn a_held_descriptor_replaces_every_bind_of_an_alias() {
    let (_dir, root) = root();
    let state = root.join("state");
    fs::create_dir(&state).expect("the directory");
    let text = exact(&state);
    let opened = fs::File::open(&state).expect("open the directory");

    let mut plan = Plan::render_only();
    plan.raw(["--bind", text.as_str(), text.as_str()]);
    plan.alias(&[(state, PathBuf::from("/view"))])
        .expect("alias");
    plan.hold_at(Path::new("/view"), opened.as_fd())
        .expect("hold");

    let pathname_binds = added(&plan)
        .windows(3)
        .filter(|args| args[0] == "--bind" && args[2].starts_with("/view"))
        .count();
    assert_eq!(pathname_binds, 0, "{:?}", added(&plan));
}

#[test]
fn a_held_descriptor_replaces_every_bind_at_its_destination() {
    let (_dir, root) = root();
    let state = root.join("state");
    fs::create_dir(&state).expect("the directory");
    let text = exact(&state);
    let opened = fs::File::open(&state).expect("open the directory");

    let mut plan = Plan::render_only();
    plan.raw([
        "--ro-bind",
        text.as_str(),
        text.as_str(),
        "--bind",
        "/elsewhere",
        text.as_str(),
        "--tmpfs",
        "/other",
    ]);
    plan.hold_at(&state, opened.as_fd()).expect("hold");

    let args = added(&plan);
    let (first, second) = (args[1], args[4]);
    assert_eq!(
        args,
        [
            "--ro-bind-fd",
            first,
            &text,
            "--bind-fd",
            second,
            &text,
            "--tmpfs",
            "/other"
        ]
    );
    // Bubblewrap uses a descriptor up when it mounts it, so each bind has
    // its own.
    assert_ne!(first, second);
    for descriptor in [first, second] {
        assert!(descriptor.parse::<i32>().expect("a descriptor number") >= 3);
    }
}

#[cfg(not(target_os = "linux"))]
#[test]
fn off_linux_nothing_is_pinned_and_nothing_is_probed() {
    let mut plan = Plan::render_only();
    let pinned = plan.pin(Path::new("/"));
    assert!(matches!(pinned, Err(Error::NotLinux { .. })), "{pinned:?}");
    assert_eq!(
        cw_sandbox::bwrap::probe(None),
        cw_sandbox::bwrap::Probe::NotLinux
    );
    assert_eq!(
        cw_sandbox::bwrap::probe_as(None, 0, 0),
        cw_sandbox::bwrap::Probe::NotLinux
    );
}

/// Git's pointers are read from disk. A checkout whose `.git` is a
/// directory needs nothing, and a file that is not a pointer is refused.
#[test]
fn git_metadata_reads_the_pointer_and_refuses_what_is_not_one() {
    let (_dir, root) = root();
    let (checkout, broken, plain) = (
        root.join("checkout"),
        root.join("broken"),
        root.join("plain"),
    );
    fs::create_dir_all(checkout.join(".git")).expect("a checkout");
    fs::create_dir_all(checkout.join("src")).expect("a directory inside it");
    fs::create_dir(&broken).expect("a worktree");
    fs::write(broken.join(".git"), b"not a pointer\n").expect("a file that is not a pointer");
    fs::create_dir(&plain).expect("a directory outside any checkout");

    let mut plan = Plan::render_only();
    plan.git_metadata(&checkout.join("src"))
        .expect("a checkout needs nothing");
    plan.git_metadata(&plain)
        .expect("outside a checkout there is nothing to mount");
    let refused = plan.git_metadata(&broken);
    let absent = plan.git_metadata(&root.join("absent"));

    assert!(matches!(refused, Err(Error::Git { .. })), "{refused:?}");
    assert!(
        matches!(absent, Err(Error::Unresolved { .. })),
        "{absent:?}"
    );
    assert_eq!(plan.args(), START);
}

/// A mount table shows a path a second time when its filesystem is mounted
/// twice. A second mount that a later one covers, or of another
/// filesystem, shows nothing.
#[test]
fn a_mount_table_shows_where_else_a_path_is_reachable() {
    let (_dir, root) = root();
    let secret = root.join("real/secret");
    fs::create_dir_all(secret.join("sub")).expect("the directories");
    fs::create_dir_all(root.join("with space")).expect("a name the table escapes");
    // Links stand in for the second mounts: each names the same directory.
    symlink(root.join("real"), root.join("view")).expect("the whole filesystem again");
    symlink(secret.join("sub"), root.join("part")).expect("part of the target again");
    symlink(root.join("real"), root.join("with space/view")).expect("an escaped mount point");
    let table = |lines: &[&str]| {
        let text: String = lines
            .iter()
            .map(|line| line.replace("ROOT", &table_text(&root)) + "\n")
            .collect();
        Mounts::parse(text.as_bytes())
    };
    let holder = "30 1 8:1 / ROOT rw - ext4 /dev/a rw";

    let cases: [(&str, Mounts, Option<PathBuf>); 7] = [
        ("no other mount", table(&[holder]), None),
        (
            "a mount of a directory above the target",
            table(&[holder, "31 30 8:1 /real ROOT/view rw - ext4 /dev/a rw"]),
            Some(root.join("view/secret")),
        ),
        (
            "a mount of a directory inside the target",
            table(&[
                holder,
                "31 30 8:1 /real/secret/sub ROOT/part rw - ext4 /dev/a rw",
            ]),
            Some(root.join("part")),
        ),
        (
            "a mount point written with an escaped space",
            table(&[
                holder,
                "31 30 8:1 /real ROOT/with\\040space/view rw - ext4 /dev/a rw",
            ]),
            Some(root.join("with space/view/secret")),
        ),
        (
            "a mount of another filesystem",
            table(&[holder, "31 30 8:2 /real ROOT/view rw - ext4 /dev/b rw"]),
            None,
        ),
        (
            "a mount of an unrelated directory",
            table(&[holder, "31 30 8:1 /other ROOT/view rw - ext4 /dev/a rw"]),
            None,
        ),
        (
            "a line that is not a mount",
            table(&[holder, "31 30 8:1", ""]),
            None,
        ),
    ];
    for (case, mounts, expected) in cases {
        assert_eq!(mounts.alias(&secret).expect("inspect"), expected, "{case}");
    }

    let unseen = Mounts::parse(b"").alias(&root.join("absent"));
    assert_eq!(unseen.expect("no table, nothing to inspect"), None);
    let absent = table(&[holder]).alias(&root.join("absent"));
    assert!(matches!(absent, Err(Error::Mask { .. })), "{absent:?}");
}

/// A mount table whose lines name the fixture root as `ROOT`.
fn table_under(root: &Path, lines: &[&str]) -> Mounts {
    let text: String = std::iter::once("30 1 8:1 / ROOT rw - ext4 /dev/a rw")
        .chain(lines.iter().copied())
        .map(|line| line.replace("ROOT", &table_text(root)) + "\n")
        .collect();
    Mounts::parse(text.as_bytes())
}

/// Whether `mask` and `hide` each refuse `home` with `files`, leaving the
/// plan as it was, or both accept it.
fn mask_and_hide_refuse(
    sentinel: &Path,
    home: &Path,
    files: &[PathBuf],
    mounts: &Mounts,
    expected: bool,
    case: &str,
) {
    let mask = Mask {
        sentinel: sentinel.to_path_buf(),
        targets: vec![home.to_path_buf()],
        files: files.to_vec(),
    };
    let mut listed = vec![home.to_path_buf()];
    listed.extend_from_slice(files);
    let mut masked = Plan::render_only();
    let mut hidden = Plan::render_only();
    for (clause, result, plan) in [
        ("mask", masked.mask(&mask, mounts), &masked),
        ("hide", hidden.hide(&listed, mounts).map(drop), &hidden),
    ] {
        if expected {
            assert!(
                matches!(result, Err(Error::Mask { .. })),
                "{case}, {clause}: {result:?}"
            );
            assert!(added(plan).is_empty(), "{case}, {clause}");
        } else {
            assert!(result.is_ok(), "{case}, {clause}: {result:?}");
        }
    }
}

/// A file beneath a listed directory is checked for other mounts of it like
/// any other listed file.
#[test]
fn a_listed_file_under_a_listed_directory_is_checked_for_other_mounts() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    for directory in ["empty", "home/sub", "vault", "view"] {
        fs::create_dir_all(root.join(directory)).expect("a directory");
    }
    let (token, nested) = (home.join("token"), home.join("sub/token"));
    fs::write(&token, b"secret\n").expect("a listed file");
    fs::write(&nested, b"secret\n").expect("a listed file further down");
    // Links stand in for the second mounts: each names the same file.
    fs::hard_link(&token, root.join("vault/token")).expect("the first file again");
    fs::hard_link(&nested, root.join("view/token")).expect("the second file again");

    let own_mount = table_under(
        &root,
        &[
            "31 30 8:2 /token ROOT/home/token rw - ext4 /dev/b rw",
            "32 30 8:2 / ROOT/vault rw - ext4 /dev/b rw",
        ],
    );
    mask_and_hide_refuse(
        &sentinel,
        &home,
        &[token],
        &own_mount,
        true,
        "its own mount",
    );

    // Only the file, not the directory that holds it, shows at `view`.
    let shown = table_under(
        &root,
        &["31 30 8:1 /home/sub ROOT/view rw - ext4 /dev/a rw"],
    );
    mask_and_hide_refuse(&sentinel, &home, &[nested], &shown, true, "a second mount");
}

/// A mount beneath a hidden directory is hidden with it, but what it shows
/// may also be reachable outside.
#[test]
fn what_a_mount_beneath_a_hidden_directory_shows_is_checked_elsewhere() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    for directory in ["empty", "home/sub", "home/linked", "src"] {
        fs::create_dir_all(root.join(directory)).expect("a directory");
    }
    // Links stand in for the mounts: each names the same directory.
    symlink(home.join("sub"), root.join("view")).expect("a second mount");
    fs::remove_dir(home.join("linked")).expect("make room for the link");
    symlink(root.join("src"), home.join("linked")).expect("a bind of an outer path");

    let cases = [
        (
            "a second mount",
            table_under(
                &root,
                &[
                    "31 30 8:2 /data ROOT/home/sub rw - ext4 /dev/b rw",
                    "32 30 8:2 /data ROOT/view rw - ext4 /dev/b rw",
                ],
            ),
            root.join("view"),
        ),
        (
            "a plain path of the outer mount",
            table_under(
                &root,
                &["31 30 8:1 /src ROOT/home/linked rw - ext4 /dev/a rw"],
            ),
            root.join("src"),
        ),
    ];
    for (case, mounts, outside) in cases {
        assert_eq!(
            mounts.alias(&home).expect("inspect"),
            Some(outside),
            "{case}"
        );
        mask_and_hide_refuse(&sentinel, &home, &[], &mounts, true, case);
    }
}

#[test]
fn a_mount_beneath_a_hidden_directory_with_no_path_outside_is_accepted() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    for directory in ["empty", "home/sub", "home/other"] {
        fs::create_dir_all(root.join(directory)).expect("a directory");
    }
    symlink(home.join("sub"), root.join("view")).expect("a second mount");
    symlink(home.join("other"), home.join("linked")).expect("a bind inside the directory");

    let cases = [
        (
            "no other path",
            table_under(
                &root,
                &["31 30 8:2 /data ROOT/home/sub rw - ext4 /dev/b rw"],
            ),
        ),
        (
            "the other path is inside the directory",
            table_under(
                &root,
                &["31 30 8:1 /home/other ROOT/home/linked rw - ext4 /dev/a rw"],
            ),
        ),
        (
            "only a covered mount has another path",
            table_under(
                &root,
                &[
                    "31 30 8:2 /data ROOT/home/sub rw - ext4 /dev/b rw",
                    "32 31 8:3 / ROOT/home/sub rw - ext4 /dev/c rw",
                    "33 30 8:2 /data ROOT/view rw - ext4 /dev/b rw",
                ],
            ),
        ),
        (
            "a mount point that cannot be inspected",
            table_under(
                &root,
                &["31 30 8:2 /data ROOT/home/absent rw - ext4 /dev/b rw"],
            ),
        ),
    ];
    for (case, mounts) in cases {
        assert_eq!(mounts.alias(&home).expect("inspect"), None, "{case}");
        mask_and_hide_refuse(&sentinel, &home, &[], &mounts, false, case);
    }
}

/// Both clauses refuse `files` and `directories`, leaving the plan as it was.
fn each_clause_refuses(
    sentinel: &Path,
    directories: &[PathBuf],
    files: &[PathBuf],
    mounts: &Mounts,
) {
    let mask = Mask {
        sentinel: sentinel.to_path_buf(),
        targets: directories.to_vec(),
        files: files.to_vec(),
    };
    let mut masked = Plan::render_only();
    let result = masked.mask(&mask, mounts);
    assert!(
        matches!(result, Err(Error::Mask { .. })),
        "mask: {result:?}"
    );
    assert!(added(&masked).is_empty(), "mask");
    let mut hidden = Plan::render_only();
    let result = hidden.hide(&[directories, files].concat(), mounts);
    assert!(
        matches!(result, Err(Error::Mask { .. })),
        "hide: {result:?}"
    );
    assert!(added(&hidden).is_empty(), "hide");
}

/// A mount of one file, with nothing below the mount's root.
#[test]
fn a_second_mount_of_a_single_file_is_checked() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    for directory in ["empty", "home", "outside"] {
        fs::create_dir(root.join(directory)).expect("a directory");
    }
    let (file, outside) = (home.join("secret"), root.join("outside/secret"));
    fs::write(&file, b"secret\n").expect("the file");
    // A link stands in for the second mount: it names the same file.
    fs::hard_link(&file, &outside).expect("the file again");

    let direct = table_under(
        &root,
        &["31 30 8:1 /home/secret ROOT/outside/secret rw - ext4 /dev/a rw"],
    );
    let alias = direct.alias(&file).expect("inspect");
    assert_eq!(
        alias.as_ref().and_then(|path| path.to_str()),
        outside.to_str()
    );
    each_clause_refuses(&sentinel, &[], std::slice::from_ref(&file), &direct);

    // Mounted at its own path too, and reached only through the directory
    // above it.
    let beneath = table_under(
        &root,
        &[
            "31 30 8:2 /secret ROOT/home/secret rw - ext4 /dev/b rw",
            "32 30 8:2 /secret ROOT/outside/secret rw - ext4 /dev/b rw",
        ],
    );
    let alias = beneath.alias(&home).expect("inspect");
    assert_eq!(
        alias.as_ref().and_then(|path| path.to_str()),
        outside.to_str()
    );
    each_clause_refuses(&sentinel, std::slice::from_ref(&home), &[], &beneath);
}

/// `PathBuf` equality ignores a trailing slash, so these compare the text.
#[test]
fn a_reported_path_does_not_end_in_a_slash() {
    let (_dir, root) = root();
    let real = root.join("real");
    fs::create_dir(&real).expect("a directory");
    symlink(&real, root.join("view")).expect("a second mount");

    let mounts = table_under(&root, &["31 30 8:1 /real ROOT/view rw - ext4 /dev/a rw"]);
    let alias = mounts.alias(&real).expect("inspect");
    assert_eq!(
        alias.as_ref().and_then(|path| path.to_str()),
        root.join("view").to_str()
    );

    let mut plan = Plan::render_only();
    let text = exact(&real);
    plan.raw(["--ro-bind", text.as_str(), "/elsewhere"]);
    let refused = plan.hide(std::slice::from_ref(&real), &Mounts::parse(b""));
    assert!(
        matches!(&refused, Err(Error::Mask { reason, .. }) if reason.ends_with("`/elsewhere`")),
        "{refused:?}"
    );
}

/// Every combination that can occur. Left out: something inside a file; a
/// path inside the hidden directory when a file is itself what is hidden;
/// stacking and a second, plain path of an object that is a plain entry of
/// the outer mount; and something inside an object for a plain path, which
/// is the same path one level down.
fn mount_rows() -> Vec<Row> {
    let mut rows = Vec::new();
    let places = [
        Place::InHolder,
        Place::MountPoint,
        Place::Beneath,
        Place::FurtherBeneath,
    ];
    for is_file in [true, false] {
        for place in places {
            let kind = if is_file { "file" } else { "directory" };
            let at = format!("{kind}, {place:?}");
            let shown: &[Shows] = if is_file {
                &[Shows::Same, Shows::Parent]
            } else {
                &[Shows::Same, Shows::Parent, Shows::Inside]
            };
            // A file that is itself hidden has no hidden directory for
            // another path to be in.
            let has_hidden_directory =
                !is_file || matches!(place, Place::Beneath | Place::FurtherBeneath);
            for &shows in shown {
                let mut fixture = Fixture::new(is_file, place);
                let view = fixture.root.join("view");
                let device = fixture.device;
                let outside = fixture.show(&view, shows, device);
                rows.push(fixture.row(format!("{at}, {shows:?}, outside"), Some(outside)));
                if !has_hidden_directory {
                    continue;
                }

                // A parent of a plain entry, mounted inside it, is itself a
                // plain path outside it, and is reported.
                let mut fixture = Fixture::new(is_file, place);
                let within = fixture.target.join("x");
                let device = fixture.device;
                fixture.show(&within, shows, device);
                let reported = (place == Place::InHolder && shows == Shows::Parent)
                    .then(|| fixture.root.join("p"));
                rows.push(fixture.row(format!("{at}, {shows:?}, inside"), reported));

                let mut fixture = Fixture::new(is_file, place);
                let within = fixture.target.join("x");
                let view = fixture.root.join("view");
                let device = fixture.device;
                fixture.show(&within, shows, device);
                let outside = fixture.show(&view, shows, device);
                rows.push(fixture.row(format!("{at}, {shows:?}, both"), Some(outside)));
            }

            for &shows in shown {
                let at = format!("{at}, {shows:?}");

                let mut fixture = Fixture::new(is_file, place);
                let view = fixture.root.join("view");
                let device = fixture.device;
                fixture.show(&view, shows, device);
                fs::remove_file(&view).expect("unlink");
                fs::create_dir(&view).expect("what covers it");
                fs::write(view.join("s"), b"other").expect("something else in it");
                fixture.cover(&view);
                rows.push(fixture.row(format!("{at}, other mount point covered"), None));

                let mut fixture = Fixture::new(is_file, place);
                let gone = fixture.root.join("gone");
                let inside = fixture.inside(shows);
                let device = fixture.device;
                fixture.mount(device, &inside, &gone);
                rows.push(fixture.row(format!("{at}, other mount point absent"), None));

                let mut fixture = Fixture::new(is_file, place);
                let view = fixture.root.join("view");
                fixture.show(&view, shows, "8:9");
                rows.push(fixture.row(format!("{at}, another filesystem, same root text"), None));

                // Stacking needs the object to be a mount point.
                if place == Place::InHolder {
                    continue;
                }
                // Mounted twice at one path: only the top one counts.
                for top_has_path in [true, false] {
                    let mut fixture = Fixture::new(is_file, place);
                    let object = fixture.object.clone();
                    fixture.mount("8:3", "/e/s", &object);
                    let view = fixture.root.join("view");
                    let (device, base) = if top_has_path {
                        ("8:3", "/e")
                    } else {
                        ("8:2", "/d")
                    };
                    fixture.base = base;
                    let outside = fixture.show(&view, shows, device);
                    rows.push(fixture.row(
                        format!("{at}, stacked, top has the path: {top_has_path}"),
                        top_has_path.then_some(outside),
                    ));
                }
            }

            // A plain entry of the outer mount is its own plain path.
            if place == Place::InHolder {
                continue;
            }

            // The object is a bind of a plain path of the outer mount.
            let mut fixture = Fixture::new(is_file, place);
            fixture.lines.clear();
            let plain = fixture.root.join("outer");
            symlink(&fixture.object, &plain).expect("the plain path");
            let object = fixture.object.clone();
            fixture.mount("8:1", "/outer", &object);
            rows.push(fixture.row(
                format!("{at}, plain path of the outer mount, outside"),
                Some(plain),
            ));

            if has_hidden_directory {
                let mut fixture = Fixture::new(is_file, place);
                fixture.lines.clear();
                let plain = fixture.target.join("x");
                symlink(&fixture.object, &plain).expect("the plain path");
                let inside = format!(
                    "/{}",
                    plain
                        .strip_prefix(&fixture.root)
                        .expect("in the root")
                        .display()
                );
                let object = fixture.object.clone();
                fixture.mount("8:1", &inside, &object);
                rows.push(
                    fixture.row(format!("{at}, plain path of the outer mount, inside"), None),
                );
            }
        }
    }

    // A mount point beneath the directory that does not exist is skipped.
    let mut fixture = Fixture::new(false, Place::InHolder);
    let gone = fixture.target.join("gone");
    let view = fixture.root.join("view");
    fixture.mount("8:2", "/d/s", &gone);
    fixture.show(&view, Shows::Same, "8:2");
    fixture.lines.pop();
    fixture.mount("8:2", "/d/s", &view);
    rows.push(fixture.row("directory, absent mount point beneath".to_owned(), None));

    rows
}

/// Every way the other path can relate to what is hidden, through `alias`
/// and then both clauses.
#[test]
fn every_kind_of_mount_is_reported_or_accepted() {
    let mut wrong = Vec::new();
    for row in mount_rows() {
        let lines: Vec<&str> = row.lines.iter().map(String::as_str).collect();
        let mounts = table_under(&row.root, &lines);
        let text = |path: &Path| exact(path).replace(&exact(&row.root), "ROOT");
        let reported = mounts.alias(&row.target).expect("inspect");
        let (got, want) = (
            reported.as_deref().map(text),
            row.reported.as_deref().map(text),
        );
        if got != want {
            wrong.push(format!("{}: got {got:?}, want {want:?}", row.label));
        }

        let target = std::slice::from_ref(&row.target);
        let (directories, files): (&[PathBuf], &[PathBuf]) = if row.target.is_file() {
            (&[], target)
        } else {
            (target, &[])
        };
        let mask = Mask {
            sentinel: row.root.join("empty"),
            targets: directories.to_vec(),
            files: files.to_vec(),
        };
        let mut masked = Plan::render_only();
        let mut hidden = Plan::render_only();
        for (clause, result, plan) in [
            ("mask", masked.mask(&mask, &mounts), &masked),
            ("hide", hidden.hide(target, &mounts).map(drop), &hidden),
        ] {
            let right = match &result {
                Err(Error::Mask { .. }) => row.reported.is_some() && added(plan).is_empty(),
                Ok(()) => row.reported.is_none(),
                Err(_) => false,
            };
            if !right {
                wrong.push(format!("{}: {clause} gave {result:?}", row.label));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A second mount inside the directory being hidden is hidden with it, also
/// for a path inside it that is listed on its own.
#[test]
fn a_listed_path_is_checked_against_the_listed_directory_around_it() {
    let (_dir, root) = root();
    let (sentinel, home) = (root.join("empty"), root.join("home"));
    let (inner, token) = (home.join("b"), home.join("b/token"));
    fs::create_dir(&sentinel).expect("the stand-in");
    fs::create_dir_all(&inner).expect("the directories");
    fs::write(&token, b"secret\n").expect("a file");
    // Links stand in for the second mounts.
    symlink(&inner, home.join("a")).expect("a mount inside the directory");
    symlink(&inner, root.join("view")).expect("a mount outside it");
    let inside = "31 30 8:1 /home/b ROOT/home/a rw - ext4 /dev/a rw";
    let outside = "32 30 8:1 /home/b ROOT/view rw - ext4 /dev/a rw";

    let within = table_under(&root, &[inside]);
    let both = table_under(&root, &[inside, outside]);
    for (mounts, refused) in [(within, false), (both, true)] {
        for (directories, files) in [
            (vec![home.clone(), inner.clone()], Vec::new()),
            (vec![inner.clone(), home.clone()], Vec::new()),
            (vec![home.clone()], vec![token.clone()]),
        ] {
            let mask = Mask {
                sentinel: sentinel.clone(),
                targets: directories.clone(),
                files: files.clone(),
            };
            let case = format!("{directories:?} {files:?}, refused: {refused}");
            let masked = Plan::render_only().mask(&mask, &mounts);
            assert_eq!(masked.is_err(), refused, "mask {case}: {masked:?}");
            let hidden = Plan::render_only().hide(&[directories, files].concat(), &mounts);
            assert_eq!(hidden.is_err(), refused, "hide {case}: {hidden:?}");
        }
    }
}

/// Spaces alone make no fields.
#[test]
fn a_mount_line_of_blanks_is_not_a_mount() {
    assert_eq!(Mounts::parse(b"    \n     \n"), Mounts::parse(b""));
}

/// A scoped rule is written as its own physical path, and `.` is not part
/// of one.
#[test]
fn a_scoped_rule_with_a_dot_in_its_path_is_refused() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    fs::create_dir_all(workspace.join("real")).expect("the workspace");
    for tail in ["./real", "./absent", "real/."] {
        let rules = [subtree(&workspace.join(tail))];
        let result = Rules::expand(
            &rules,
            Some(WriteScope {
                root: &workspace,
                rules: &rules,
            }),
        );
        assert!(
            matches!(result, Err(Error::Scope { .. })),
            "{tail}: {result:?}"
        );
    }
}

/// A rule for the entries of a directory grants each of them and not the
/// directory itself, scoped or not.
#[test]
fn a_rule_for_the_entries_of_a_directory_does_not_name_it() {
    let (_dir, root) = root();
    let data = root.join("data");
    fs::create_dir_all(data.join("sub")).expect("a directory in it");
    fs::write(data.join("file"), b"").expect("a file in it");
    let rules = [format!("{}/*", data.display())];

    for scope in [
        None,
        Some(WriteScope {
            root: &root,
            rules: &rules,
        }),
    ] {
        let rules = Rules::expand(&rules, scope).expect("expand");
        let mut plan = Plan::render_only();
        mount_all(&mut plan, &rules);

        assert_eq!(
            rules.writable_roots(),
            [data.join("file"), data.join("sub")]
        );
    }
}

/// A deny for the entries of a link that names one writable file names no
/// path at all.
#[test]
fn a_deny_for_the_entries_of_a_link_to_a_file_names_nothing() {
    let (_dir, root) = root();
    let file = root.join("file");
    fs::write(&file, b"").expect("a file");
    symlink(&file, root.join("alias")).expect("a link to it");
    let modify = [
        exact(&file),
        deny(&format!("{}/*", root.join("alias").display())),
    ];

    let rules = Rules::expand(&modify, None).expect("expand");
    let mut plan = Plan::render_only();

    mount_all(&mut plan, &rules);
}

#[test]
fn deny_overlap_uses_the_same_physical_path_as_the_grant() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let link = root.join("linked");
    let secret = workspace.join("app/.env");
    let sibling = workspace.join("app/log");
    fs::create_dir_all(workspace.join("app")).expect("workspace");
    fs::write(&secret, b"").expect("protected file");
    fs::write(&sibling, b"").expect("other file");
    symlink(&workspace, &link).expect("workspace link");
    let wildcard = format!("{}/**/.env", link.display());
    for (allow, denied) in [
        (subtree(&workspace), exact(&link.join("absent"))),
        (subtree(&link), subtree(&link.join("missing"))),
        (subtree(&workspace), wildcard.clone()),
        (exact(&secret), wildcard.clone()),
    ] {
        let modify = [allow, deny(&denied)];
        let (error, plan) = refused(&modify, Unmountable::Refuse);
        assert!(matches!(error, Error::Deny { .. }), "{error:?}");
        assert_eq!(plan.args(), START);
        let (guarded, _) = mounted(&modify, Unmountable::Defer);
        let name = exact(&secret);
        assert_eq!(
            guarded
                .args()
                .windows(3)
                .any(|args| args == ["--ro-bind", &name, &name]),
            denied == wildcard,
        );
    }
    let (plan, _) = mounted(&[exact(&sibling), deny(&wildcard)], Unmountable::Refuse);
    assert_eq!(added(&plan)[1], exact(&sibling));
}

#[test]
fn aliases_use_physical_sources_and_never_grant_extra_writes() {
    let (_dir, root) = root();
    let host = root.join("host");
    let link = root.join("link");
    let state = host.join("state");
    fs::create_dir_all(&state).expect("state");
    symlink(&host, &link).expect("host link");
    let pairs = [(link, PathBuf::from("/view"))];
    let mut readonly = Plan::empty_root(Wrapper::Host, Network::None);
    let before = readonly.args().len();
    readonly.alias(&pairs).expect("alias");
    assert_eq!(
        readonly.args()[before..],
        ["--dir", "/view", "--ro-bind", &exact(&host), "/view"]
    );
    let sentinel = root.join("sentinel");
    fs::create_dir(&sentinel).expect("mask stand-in");
    let mask = Mask {
        sentinel,
        targets: vec![state.clone()],
        files: vec![],
    };
    let masked = readonly.mask(&mask, &Mounts::parse(b""));
    assert!(matches!(masked, Err(Error::Mask { .. })), "{masked:?}");
    let hidden = readonly.hide(std::slice::from_ref(&state), &Mounts::parse(b""));
    assert!(matches!(hidden, Err(Error::Mask { .. })), "{hidden:?}");

    let (mut plan, _) = mounted(
        &[subtree(&host), deny(&subtree(&state))],
        Unmountable::Refuse,
    );
    let before = plan.args().len();
    plan.alias(&pairs).expect("alias");
    assert_eq!(
        plan.args()[before..],
        [
            "--dir",
            "/view",
            "--bind",
            &exact(&host),
            "/view",
            "--bind",
            &exact(&host),
            "/view",
            "--ro-bind",
            &exact(&state),
            "/view/state",
        ]
    );
    plan.alias(&[(state, PathBuf::from("/readonly"))])
        .expect("nested alias");
    assert!(plan.args().ends_with(&[
        "--ro-bind".into(),
        exact(&host.join("state")),
        "/readonly".into()
    ]));
}

#[test]
fn rules_cover_an_earlier_writable_identity_bind() {
    let (_dir, root) = root();
    let cache = root.join("cache");
    let link = root.join("link");
    let parent = cache.join("nested");
    let key = parent.join("key");
    fs::create_dir_all(&parent).expect("cache");
    fs::write(&key, b"").expect("key");
    symlink(&cache, &link).expect("cache link");
    for grant in [&cache, &link] {
        let mut plan = Plan::render_only();
        plan.raw(["--bind".to_owned(), exact(grant), exact(grant)]);
        let before = plan.args().to_vec();
        for denied in [
            exact(&parent.join("absent")),
            format!("{}/*.env", parent.display()),
        ] {
            let modify = [deny(&denied)];
            let rules = Rules::expand(&modify, None).expect("rules");
            let refusal = plan.rules(&rules, Unmountable::Refuse);
            assert!(matches!(refusal, Err(Error::Deny { .. })), "{refusal:?}");
            assert_eq!(plan.args(), before);
            let unmounted = plan.rules(&rules, Unmountable::Defer).expect("guarded");
            assert_eq!(unmounted.denies.len(), 1, "{unmounted:?}");
            assert_eq!(plan.args(), before);
        }
        let modify = [deny(&exact(&key))];
        let rules = Rules::expand(&modify, None).expect("rules");
        mount_all(&mut plan, &rules);
        assert!(plan.args().ends_with(&[
            "--bind".into(),
            exact(&parent),
            exact(&parent),
            "--ro-bind".into(),
            exact(&key),
            exact(&key),
        ]));
    }
}

/// A deny beneath a narrow re-allow anchors its writable parents after the
/// re-allow's bind, and before the deny's read-only bind.
#[test]
fn a_deny_beneath_a_narrow_reallow_pins_its_writable_parents() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let state = workspace.join(".state");
    let scratch = state.join("tmp");
    let upper = scratch.join("a");
    let lower = upper.join("b");
    let key = lower.join("key");
    fs::create_dir_all(&lower).expect("the directories");
    fs::write(&key, b"key\n").expect("the denied file");
    let modify = [
        subtree(&workspace),
        deny(&subtree(&state)),
        subtree(&scratch),
        deny(&exact(&key)),
    ];

    let (plan, _) = mounted(&modify, Unmountable::Refuse);

    let (workspace, state, scratch, upper, lower, key) = (
        exact(&workspace),
        exact(&state),
        exact(&scratch),
        exact(&upper),
        exact(&lower),
        exact(&key),
    );
    assert_eq!(
        added(&plan),
        [
            "--bind",
            &workspace,
            &workspace,
            "--ro-bind",
            &state,
            &state,
            "--bind",
            &scratch,
            &scratch,
            "--bind",
            &upper,
            &upper,
            "--bind",
            &lower,
            &lower,
            "--ro-bind",
            &key,
            &key,
        ]
    );
}

/// A broader positive bind covers an earlier narrower bind of a deny's
/// parent, so the parent is re-bound on top before the deny is mounted.
#[test]
fn a_deny_parent_covered_by_a_broader_bind_is_reanchored() {
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let parent = workspace.join("a");
    let key = parent.join("key");
    fs::create_dir_all(&parent).expect("the directories");
    fs::write(&key, b"key\n").expect("the denied file");

    let (from_rules, _) = mounted(
        &[subtree(&parent), subtree(&workspace), deny(&exact(&key))],
        Unmountable::Refuse,
    );

    let mut from_raw = Plan::render_only();
    from_raw.raw(["--bind".to_owned(), exact(&parent), exact(&parent)]);
    let modify = [subtree(&workspace), deny(&exact(&key))];
    let rules = Rules::expand(&modify, None).expect("expand the rules");
    mount_all(&mut from_raw, &rules);

    let (workspace, parent, key) = (exact(&workspace), exact(&parent), exact(&key));
    let expected = [
        "--bind",
        &parent,
        &parent,
        "--bind",
        &workspace,
        &workspace,
        "--bind",
        &parent,
        &parent,
        "--ro-bind",
        &key,
        &key,
    ];
    assert_eq!(added(&from_rules), expected);
    assert_eq!(added(&from_raw), expected);
}

/// Put `pointer` at `path`, where `text` would be a good pointer.
fn write_pointer(path: &Path, pointer: Pointer, text: &str) {
    match pointer {
        Pointer::Link => {
            let target = path.with_extension("real");
            fs::write(&target, text).expect("the linked pointer");
            symlink(&target, path).expect("the link");
        }
        Pointer::NotAFile if path.ends_with("commondir") => {
            fs::create_dir(path).expect("a directory for a pointer");
        }
        Pointer::NotAFile => {
            let made = Command::new("mkfifo")
                .arg(path)
                .status()
                .expect("run mkfifo");
            assert!(made.success(), "mkfifo: {made}");
        }
        Pointer::TooLarge => {
            let padded = format!("{text}{}", " ".repeat(8 * 1024));
            fs::write(path, padded).expect("the large pointer");
        }
    }
}

#[test]
fn a_git_pointer_that_is_not_a_small_regular_file_is_refused() {
    for name in [".git", "commondir"] {
        for pointer in [Pointer::Link, Pointer::NotAFile, Pointer::TooLarge] {
            let (_dir, root) = root();
            let (worktree, metadata) = (root.join("worktree"), root.join("metadata"));
            fs::create_dir(&worktree).expect("the worktree");
            fs::create_dir(&metadata).expect("the Git directory");
            let path = if name == ".git" {
                write_pointer(&worktree.join(name), pointer, "gitdir: ../metadata\n");
                worktree.join(name)
            } else {
                fs::write(worktree.join(".git"), "gitdir: ../metadata\n").expect("the pointer");
                write_pointer(&metadata.join(name), pointer, ".\n");
                metadata.join(name)
            };
            let mut plan = Plan::render_only();

            let refused = plan.git_metadata(&worktree);

            assert!(
                matches!(&refused, Err(Error::Io { path: at, .. }) if *at == path),
                "{name} {pointer:?}: {refused:?}"
            );
            assert_eq!(plan.args(), START, "{name} {pointer:?}");
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_git_directory_under_tmp_without_head_is_refused() {
    let dir = tempfile::tempdir_in("/tmp").expect("a root under /tmp");
    let root = dir.path().canonicalize().expect("resolve the root");
    let (worktree, metadata) = (root.join("worktree"), root.join("metadata"));
    fs::create_dir(&worktree).expect("the worktree");
    fs::create_dir(&metadata).expect("a directory without HEAD");
    fs::write(worktree.join(".git"), "gitdir: ../metadata\n").expect("the pointer");
    let mut plan = Plan::render_only();

    let refused = plan.git_metadata(&worktree);

    assert!(
        matches!(&refused, Err(Error::Git { path, .. }) if *path == metadata),
        "{refused:?}"
    );
    assert_eq!(plan.args(), START);
}

#[test]
fn a_root_subtree_mounts_the_filesystem_root() {
    let modify = ["/**".to_owned()];
    let rules = Rules::expand(&modify, None).expect("expand root");
    assert_eq!(rules.writable_roots(), &[PathBuf::from("/")]);
    let deny = ["!/**".to_owned()];
    let denied = Rules::expand(&deny, None).expect("expand root deny");
    let mut plan = Plan::render_only();
    mount_all(&mut plan, &denied);
    assert_eq!(plan.args()[START.len()..], ["--ro-bind", "/", "/"]);
}

/// Every Bubblewrap rule entry point requires every rule, positive or
/// `!`-marked, to be absolute before reading the filesystem, whatever the
/// working directory holds.
#[test]
fn bwrap_rule_entry_points_require_absolute_rules() {
    assert!(Path::new("Cargo.toml").is_file(), "working directory file");
    assert!(Path::new("src").is_dir(), "working directory folder");
    let (_dir, root) = root();
    let workspace = root.join("workspace");
    let src = workspace.join("src");
    fs::create_dir_all(&src).expect("workspace src");
    let missing_root = root.join("missing");

    for rule in [
        // Exact, existing in cwd and absent.
        "Cargo.toml",
        "!Cargo.toml",
        "src",
        "!src",
        "src/absent",
        "!src/absent",
        "./Cargo.toml",
        "!./Cargo.toml",
        "../Cargo.toml",
        "!../Cargo.toml",
        // Trailing subtree, existing in cwd and absent.
        "src/**",
        "!src/**",
        "absent/**",
        "!absent/**",
        "./src/**",
        "!./src/**",
        // Wildcard.
        "*.toml",
        "!*.toml",
        "src/*.rs",
        "!src/*.rs",
        "**/.env",
        "!**/.env",
        "src/?",
        "!src/?",
        // Empty and double-bang.
        "",
        "!",
        "!!/abs",
    ] {
        let (expected_what, expected_path) = match rule.strip_prefix('!') {
            Some(denied) => ("deny rule", Path::new(denied)),
            None => ("write rule", Path::new(rule)),
        };
        let assert_relative = |label: &str, error: Error| {
            assert!(
                matches!(
                    &error,
                    Error::Relative { what, path }
                        if *what == expected_what && path.as_path() == expected_path
                ),
                "{label} ({rule:?}): {error:?}"
            );
        };

        let solo = [rule.to_owned()];
        assert_relative(
            "Rules::expand",
            Rules::expand(&solo, None).expect_err("relative rule must fail"),
        );

        // Checked before inspecting scope or canonicalizing the prep root.
        let scope = WriteScope {
            root: &missing_root,
            rules: &solo,
        };
        assert_relative(
            "Rules::expand scoped",
            Rules::expand(&solo, Some(scope)).expect_err("relative scoped rule must fail"),
        );
        assert_relative(
            "write_grants",
            write_grants(&solo).expect_err("relative grant list must fail"),
        );
        assert_relative(
            "prepare_write_grants",
            prepare_write_grants(&solo, &missing_root).expect_err("relative prep list must fail"),
        );

        // Also refused when mixed with valid absolute rules.
        let mixed = [
            subtree(&workspace),
            deny(&subtree(&src)),
            subtree(&src.join("ok")),
            rule.to_owned(),
        ];
        assert_relative(
            "Rules::expand mixed",
            Rules::expand(&mixed, None).expect_err("mixed relative rule must fail"),
        );
        assert_relative(
            "write_grants mixed",
            write_grants(&mixed).expect_err("mixed relative grant list must fail"),
        );
        assert_relative(
            "prepare_write_grants mixed",
            prepare_write_grants(&mixed, &missing_root).expect_err("mixed relative prep must fail"),
        );
    }

    assert!(!missing_root.exists(), "missing root must not be created");

    // Relative deny beside a writable root (the ORB-45264 case).
    let relative_deny = [subtree(&src), deny("src/absent")];
    let error = Rules::expand(&relative_deny, None).expect_err("relative deny must fail");
    assert!(
        matches!(
            &error,
            Error::Relative { what: "deny rule", path } if path == Path::new("src/absent")
        ),
        "{error:?}"
    );

    // Absolute exact, subtree and wildcard rules keep working.
    let kept = workspace.join("kept.txt");
    let nested = src.join("ok");
    fs::write(&kept, b"").expect("kept file");
    let absolute_rules = [
        exact(&kept),
        subtree(&workspace),
        deny(&subtree(&src)),
        format!("{}/*.toml", workspace.display()),
        subtree(&nested),
    ];
    let rules = Rules::expand(&absolute_rules, None).expect("absolute rules expand");
    assert!(rules.writable_roots().contains(&workspace));
    assert!(rules.writable_roots().contains(&kept));
    let grants = write_grants(&absolute_rules).expect("absolute write_grants");
    assert_eq!(grants.len(), 1);
    assert_eq!(grants[0].path, nested);
    let prepared = prepare_write_grants(&absolute_rules, &workspace).expect("absolute prep");
    assert_eq!(prepared.created, std::slice::from_ref(&nested));
    assert!(nested.is_dir());
    let rules = Rules::expand(&absolute_rules, None).expect("absolute rules expand after prep");
    assert!(rules.writable_roots().contains(&nested));
}
