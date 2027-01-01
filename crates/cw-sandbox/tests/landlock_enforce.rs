//! Landlock enforcement with real confined children: each test asserts on
//! what the kernel did, not on the grants.
//!
//! These need a Linux kernel with Landlock, which a developer's machine or a
//! container may lack. Without it a test prints a visible `SKIP:` line and
//! passes. With `CW_SANDBOX_REQUIRE_LANDLOCK=1`, as the Linux CI job sets
//! it, a missing capability fails the test instead (STD-04 R8, R10).
//!
//! Every child runs through `cw-supervise` with a deadline, under temporary
//! roots, with a cleared environment. Paths reach a script as environment
//! variables, since a temporary directory may hold a space.

#![cfg(target_os = "linux")]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "enforcement fixture: builds the trees a child is confined to, reads back what it \
              wrote, and reads the one variable that turns a skip into a failure"
)]

use cw_sandbox::Error;
use cw_sandbox::fd::Inherited;
use cw_sandbox::landlock::{
    self, Boundary, Extra, MINIMUM_ABI, NETWORK_ABI, PathGrant, Ruleset, Scope, WRITE_ABI,
    tcp_connect_only,
};
use cw_supervise::{End, Run};
use std::io::Write as _;
use std::net::TcpListener;
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

/// Set to `1` in CI so a kernel without the needed Landlock ABI fails these
/// tests instead of skipping them.
const REQUIRE: &str = "CW_SANDBOX_REQUIRE_LANDLOCK";

/// Longer than any child here needs; a hung child fails its test.
const DEADLINE: Duration = Duration::from_secs(30);

const PYTHON: &str = "/usr/bin/python3";

/// What a confined child must read to run a shell, `cat` and `python3` on
/// an ordinary Linux host. The crate ships no such list; this one is the
/// test's own.
const RUNTIME: [&str; 7] = ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/etc"];

/// Device nodes a shell redirection or an interpreter opens.
const DEVICES: [&str; 3] = ["/dev/null", "/dev/zero", "/dev/urandom"];

/// Bind a TCP socket to any local port, and say whether that was refused.
const BIND: &str = r#"import socket
probe = socket.socket()
try:
    probe.bind(("127.0.0.1", 0))
    print("BIND_ALLOWED")
except OSError:
    print("BIND_REFUSED")
finally:
    probe.close()
"#;

/// One script for the TCP tests: connect to each port named, and say which
/// were refused.
const CONNECT: &str = r#"import socket, sys
for name, port in zip(sys.argv[1::2], sys.argv[2::2]):
    probe = socket.socket()
    try:
        probe.connect(("127.0.0.1", int(port)))
        print(name + "_CONNECTED")
    except OSError:
        print(name + "_REFUSED")
    finally:
        probe.close()
"#;

const READ_ONLY: Scope = Scope {
    confine_writes: false,
    deny_tcp: false,
};

const WRITE_CONFINED: Scope = Scope {
    confine_writes: true,
    deny_tcp: false,
};

/// Two temporary trees: `root`, which a test grants, and `host`, which
/// stands for the rest of the machine and is never granted.
struct Fixture {
    _root: tempfile::TempDir,
    _host: tempfile::TempDir,
    root: PathBuf,
    host: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root_dir = tempfile::tempdir().expect("root tempdir");
        let host_dir = tempfile::tempdir().expect("host tempdir");
        let root = root_dir.path().canonicalize().expect("canonical root");
        let host = host_dir.path().canonicalize().expect("canonical host");
        Self {
            _root: root_dir,
            _host: host_dir,
            root,
            host,
        }
    }
}

/// What a child printed and how it ended.
struct Output {
    stdout: String,
    stderr: String,
    end: String,
}

impl Output {
    fn assert_returned(&self, sentinel: &str) {
        assert!(
            self.stdout.contains(sentinel),
            "expected `{sentinel}`: end={} stdout={:?} stderr={:?}",
            self.end,
            self.stdout,
            self.stderr
        );
    }

    fn assert_withheld(&self, sentinel: &str) {
        assert!(
            !self.stdout.contains(sentinel),
            "sentinel `{sentinel}` reached the caller: stdout={:?} stderr={:?}",
            self.stdout,
            self.stderr
        );
    }
}

/// Whether the kernel has Landlock at `needed`. When it has not: a failure
/// under [`REQUIRE`], and otherwise a `SKIP:` line and `false`.
fn kernel_has(needed: i64, what: &str) -> bool {
    let abi = landlock::abi();
    if abi >= needed {
        return true;
    }
    let detail = format!(
        "{what} needs Landlock ABI {needed}; this kernel answered {abi} ({})",
        landlock::probe().detail
    );
    assert!(
        std::env::var_os(REQUIRE).is_none_or(|value| value != "1"),
        "{REQUIRE}=1: {detail}"
    );
    // Written past the test harness capture, so the skip shows in any run.
    let _written = writeln!(
        std::io::stderr(),
        "SKIP: {detail}; set {REQUIRE}=1 to fail instead of skipping"
    );
    false
}

/// Whether `python3` is there for the checks no shell built-in can make. A
/// failure under [`REQUIRE`], like a missing kernel capability.
fn has_python(what: &str) -> bool {
    if Path::new(PYTHON).is_file() {
        return true;
    }
    assert!(
        std::env::var_os(REQUIRE).is_none_or(|value| value != "1"),
        "{REQUIRE}=1: {what} needs {PYTHON}"
    );
    let _written = writeln!(
        std::io::stderr(),
        "SKIP: {what} needs {PYTHON}; set {REQUIRE}=1 to fail instead of skipping"
    );
    false
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
    std::fs::write(path, contents).expect("write fixture file");
}

/// The runtime grants: carved, so a test's read restriction binds them too.
fn runtime() -> Vec<PathGrant> {
    let mut grants: Vec<PathGrant> = Vec::new();
    for path in RUNTIME {
        let Ok(canonical) = Path::new(path).canonicalize() else {
            continue;
        };
        let grant = if canonical.is_dir() {
            PathGrant::read_tree(canonical)
        } else {
            PathGrant::read_file(canonical)
        };
        if !grants.contains(&grant) {
            grants.push(grant);
        }
    }
    grants
}

/// The devices a child uses, writable where `scope` confines writes.
fn devices(scope: Scope) -> Vec<PathGrant> {
    DEVICES
        .iter()
        .map(Path::new)
        .filter(|path| path.exists())
        .map(|path| {
            if scope.confine_writes {
                PathGrant::write_file(path.to_path_buf())
            } else {
                PathGrant::read_file(path.to_path_buf())
            }
        })
        .collect()
}

/// `program -c script` with a cleared environment and `vars` set.
fn script(program: &str, script: &str, vars: &[(&str, &Path)]) -> Command {
    let mut command = Command::new(program);
    command
        .args(["-c", script])
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .current_dir("/");
    for (name, value) in vars {
        command.env(name, value);
    }
    command
}

/// Run an already confined command to its end.
fn finish(command: Command) -> Output {
    let outcome = Run::new(command, DEADLINE).run().expect("run the child");
    assert!(
        matches!(outcome.end, End::Exited(_)),
        "the child did not exit on its own: {:?}",
        outcome.end
    );
    Output {
        stdout: String::from_utf8_lossy(&outcome.stdout.bytes).into_owned(),
        stderr: String::from_utf8_lossy(&outcome.stderr.bytes).into_owned(),
        end: format!("{:?}", outcome.end),
    }
}

/// Confine `/bin/sh -c shell` to `boundary` beside the runtime grants, in
/// the crate's order: rights, then grants, then the ruleset.
fn confined(
    boundary: &Boundary,
    scope: Scope,
    extra_carved: &[PathGrant],
    shell: &str,
    vars: &[(&str, &Path)],
) -> Output {
    let scope = scope
        .require(landlock::abi())
        .expect("the kernel holds the scope");
    let mut carved = runtime();
    carved.extend_from_slice(extra_carved);
    let compiled = boundary
        .grants(Extra {
            carved: &carved,
            uncarved: &devices(scope),
        })
        .expect("compile the boundary");
    let mut command = script("/bin/sh", shell, vars);
    Ruleset::new(&compiled.grants, scope)
        .expect("build the ruleset")
        .confine(&mut command)
        .expect("attach the ruleset");
    finish(command)
}

#[test]
fn a_confined_child_reads_its_roots_and_nothing_else() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let input = fixture.root.join("input.txt");
    let secret = fixture.host.join("secret.txt");
    write(&input, "READABLE");
    write(&secret, "HOST_SENTINEL");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        READ_ONLY,
        &[],
        r#"cat "$INPUT"; cat "$SECRET"; ls "$HOST" && echo LISTED_HOST; echo DONE"#,
        &[
            ("INPUT", &input),
            ("SECRET", &secret),
            ("HOST", &fixture.host),
        ],
    );

    output.assert_returned("READABLE");
    output.assert_returned("DONE");
    output.assert_withheld("HOST_SENTINEL");
    output.assert_withheld("LISTED_HOST");
}

/// A grandchild is confined like the child: the domain is inherited across
/// `fork` and `exec`.
#[test]
fn a_descendant_of_the_confined_child_is_confined_too() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let secret = fixture.host.join("secret.txt");
    write(&secret, "HOST_SENTINEL");

    let output = confined(
        &Boundary::default(),
        READ_ONLY,
        &[],
        r#"/bin/sh -c '/bin/sh -c "cat \"\$SECRET\"; echo GRANDCHILD_RAN"'"#,
        &[("SECRET", &secret)],
    );

    output.assert_returned("GRANDCHILD_RAN");
    output.assert_withheld("HOST_SENTINEL");
}

/// The command holds its ruleset for as long as it exists: each child it
/// starts is confined, whatever this process opens in between.
#[test]
fn a_command_confines_every_child_it_starts() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let input = fixture.root.join("input.txt");
    let secret = fixture.host.join("secret.txt");
    write(&input, "READABLE");
    write(&secret, "HOST_SENTINEL");
    let compiled = Boundary {
        read: vec![fixture.root.clone()],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &runtime(),
        uncarved: &[],
    })
    .expect("compile the boundary");
    let mut command = script(
        "/bin/sh",
        r#"cat "$INPUT"; cat "$SECRET""#,
        &[("INPUT", &input), ("SECRET", &secret)],
    );
    command.stdin(std::process::Stdio::null());
    Ruleset::new(&compiled.grants, READ_ONLY)
        .expect("build the ruleset")
        .confine(&mut command)
        .expect("attach the ruleset");

    for _ in 0..2 {
        let output = command.output().expect("run the child");
        let _opened = std::fs::File::open(&input).expect("open another file");

        assert_eq!(String::from_utf8_lossy(&output.stdout), "READABLE");
    }
}

/// A scope that does not confine writes leaves them to the kernel's default:
/// the ruleset handles read rights only.
#[test]
fn a_scope_without_write_confinement_does_not_stop_a_write() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let target = fixture.host.join("written.txt");

    let output = confined(
        &Boundary::default(),
        READ_ONLY,
        &[],
        r#"echo WRITTEN > "$TARGET" && echo WROTE"#,
        &[("TARGET", &target)],
    );

    output.assert_returned("WROTE");
    assert_eq!(
        std::fs::read_to_string(&target).expect("read back"),
        "WRITTEN\n"
    );
}

#[test]
fn a_write_confined_child_writes_only_inside_its_write_roots() {
    if !kernel_has(WRITE_ABI, "the write boundary") {
        return;
    }
    let fixture = Fixture::new();
    let state = fixture.host.join("state");
    let inside = state.join("in.txt");
    let outside = fixture.root.join("out.txt");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        write: vec![state.clone()],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        WRITE_CONFINED,
        &[],
        r#"echo IN > "$INSIDE" && echo WROTE_INSIDE; echo OUT > "$OUTSIDE" && echo WROTE_OUTSIDE
           mkdir "$ROOT/made" && echo MADE_DIR; echo DONE"#,
        &[
            ("INSIDE", &inside),
            ("OUTSIDE", &outside),
            ("ROOT", &fixture.root),
        ],
    );

    output.assert_returned("WROTE_INSIDE");
    output.assert_returned("DONE");
    output.assert_withheld("WROTE_OUTSIDE");
    output.assert_withheld("MADE_DIR");
    assert_eq!(std::fs::read_to_string(&inside).expect("read back"), "IN\n");
    assert!(!outside.exists(), "a read root is not writable");
    assert!(!fixture.root.join("made").exists());
}

/// `truncate(2)` by path opens nothing for writing, so only the truncate
/// right stops it. `O_TRUNC` coverage alone cannot pass this.
#[test]
fn a_write_confined_child_cannot_truncate_by_path_outside_its_write_roots() {
    if !kernel_has(WRITE_ABI, "the truncate right") || !has_python("the truncate check") {
        return;
    }
    let fixture = Fixture::new();
    let sentinel = fixture.root.join("sentinel.txt");
    write(&sentinel, "OUTSIDE_SENTINEL");
    let state = fixture.host.join("state");
    let allowed = state.join("allowed.txt");
    write(&allowed, "BEFORE");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        write: vec![state],
        ..Boundary::default()
    };
    let truncate = r#"import os, sys
try:
    os.truncate(sys.argv[1], 0)
    print("TRUNCATED")
except OSError:
    print("TRUNCATE_REFUSED")
"#;
    let truncate_file = fixture.root.join("truncate.py");
    write(&truncate_file, truncate);

    let refused = confined(
        &boundary,
        WRITE_CONFINED,
        &[],
        r#"python3 "$SCRIPT" "$TARGET""#,
        &[("SCRIPT", &truncate_file), ("TARGET", &sentinel)],
    );
    refused.assert_returned("TRUNCATE_REFUSED");
    refused.assert_withheld("TRUNCATED");
    assert_eq!(
        std::fs::read(&sentinel).expect("read sentinel"),
        b"OUTSIDE_SENTINEL"
    );

    let permitted = confined(
        &boundary,
        WRITE_CONFINED,
        &[],
        r#"python3 "$SCRIPT" "$TARGET""#,
        &[("SCRIPT", &truncate_file), ("TARGET", &allowed)],
    );
    permitted.assert_returned("TRUNCATED");
    assert_eq!(std::fs::read(&allowed).expect("read allowed"), b"");
}

/// The control for the TCP tests below: with no ruleset the same scripts
/// connect and bind, so a refusal there is Landlock's and not the host's.
#[test]
fn an_unconfined_child_connects_and_binds() {
    if !has_python("the connect check") {
        return;
    }
    let fixture = Fixture::new();
    let connect = fixture.root.join("connect.py");
    let bind = fixture.root.join("bind.py");
    write(&connect, CONNECT);
    write(&bind, BIND);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    let port = listener.local_addr().expect("local addr").port();

    let output = finish(script(
        "/bin/sh",
        &format!(r#"python3 "$SCRIPT" LISTENER {port}; python3 "$BIND""#),
        &[("SCRIPT", &connect), ("BIND", &bind)],
    ));

    output.assert_returned("LISTENER_CONNECTED");
    output.assert_returned("BIND_ALLOWED");
}

#[test]
fn a_child_with_tcp_denied_cannot_connect_or_bind() {
    if !kernel_has(NETWORK_ABI, "refusing TCP") || !has_python("the connect check") {
        return;
    }
    let fixture = Fixture::new();
    let connect = fixture.root.join("connect.py");
    let bind = fixture.root.join("bind.py");
    write(&connect, CONNECT);
    write(&bind, BIND);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    let port = listener.local_addr().expect("local addr").port();
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        Scope {
            confine_writes: true,
            deny_tcp: true,
        },
        &[],
        &format!(r#"python3 "$SCRIPT" LISTENER {port}; python3 "$BIND""#),
        &[("SCRIPT", &connect), ("BIND", &bind)],
    );

    output.assert_returned("LISTENER_REFUSED");
    output.assert_withheld("LISTENER_CONNECTED");
    output.assert_returned("BIND_REFUSED");
    output.assert_withheld("BIND_ALLOWED");
}

/// The network-only ruleset grants one connect port and no filesystem right:
/// the child still reads any file, reaches only that port, and binds none.
#[test]
fn a_tcp_connect_only_child_reaches_its_one_port_and_binds_none() {
    if !kernel_has(NETWORK_ABI, "the TCP-only ruleset") || !has_python("the connect check") {
        return;
    }
    let fixture = Fixture::new();
    let connect = fixture.host.join("connect.py");
    let bind = fixture.host.join("bind.py");
    write(&connect, CONNECT);
    write(&bind, BIND);
    let allowed = TcpListener::bind("127.0.0.1:0").expect("bind the allowed listener");
    let other = TcpListener::bind("127.0.0.1:0").expect("bind the other listener");
    let allowed_port = allowed.local_addr().expect("local addr").port();
    let other_port = other.local_addr().expect("local addr").port();
    let mut command = script(
        "/bin/sh",
        &format!(r#"python3 "$SCRIPT" ALLOWED {allowed_port} OTHER {other_port}; python3 "$BIND""#),
        &[("SCRIPT", &connect), ("BIND", &bind)],
    );

    tcp_connect_only(&mut command, allowed_port).expect("attach the TCP ruleset");
    let output = finish(command);

    output.assert_returned("ALLOWED_CONNECTED");
    output.assert_returned("OTHER_REFUSED");
    output.assert_withheld("OTHER_CONNECTED");
    output.assert_returned("BIND_REFUSED");
    output.assert_withheld("BIND_ALLOWED");
}

/// A write tree grant includes read. It must not undo a read deny beneath
/// the write root, for a file that exists or for one created later.
#[test]
fn a_write_root_above_a_read_deny_cannot_read_the_denied_subtree() {
    if !kernel_has(WRITE_ABI, "the write boundary") {
        return;
    }
    let fixture = Fixture::new();
    let data = fixture.root.join("data");
    let public = data.join("public.txt");
    let secret = data.join("private/key");
    let fresh = data.join("private/fresh");
    write(&public, "PUBLIC_SENTINEL\n");
    write(&secret, "SECRET_SENTINEL");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        read_denies: vec![data.join("private")],
        write: vec![data.clone()],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        WRITE_CONFINED,
        &[],
        r#"cat "$SECRET"; ls "$PRIVATE" && echo LISTED_PRIVATE
           cat "$PUBLIC" && echo MORE >> "$PUBLIC" && cat "$PUBLIC"
           echo NEW_SECRET > "$FRESH" && echo WROTE_FRESH; cat "$FRESH"; echo DONE"#,
        &[
            ("SECRET", &secret),
            ("PRIVATE", &data.join("private")),
            ("PUBLIC", &public),
            ("FRESH", &fresh),
        ],
    );

    output.assert_returned("DONE");
    output.assert_withheld("SECRET_SENTINEL");
    output.assert_withheld("LISTED_PRIVATE");
    // A sibling in the same write root still reads and writes.
    output.assert_returned("PUBLIC_SENTINEL");
    output.assert_returned("MORE");
    // A name created inside the denied directory is written and not read
    // back: a read deny is not a write deny.
    output.assert_returned("WROTE_FRESH");
    output.assert_withheld("NEW_SECRET");
    assert_eq!(
        std::fs::read_to_string(&fresh).expect("read from the parent"),
        "NEW_SECRET\n"
    );
}

/// A read deny on a directory that does not exist when the child starts.
#[test]
fn a_read_deny_holds_for_a_directory_the_child_creates_later() {
    if !kernel_has(WRITE_ABI, "the write boundary") {
        return;
    }
    let fixture = Fixture::new();
    let data = fixture.root.join("data");
    std::fs::create_dir(&data).expect("data");
    let later = data.join("later");
    let created = later.join("key");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        read_denies: vec![later.clone()],
        write: vec![data],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        WRITE_CONFINED,
        &[],
        r#"mkdir -p "$LATER" && echo LATER_SECRET > "$CREATED" && echo WROTE; cat "$CREATED""#,
        &[("LATER", &later), ("CREATED", &created)],
    );

    output.assert_returned("WROTE");
    output.assert_withheld("LATER_SECRET");
    assert_eq!(
        std::fs::read_to_string(&created).expect("read from the parent"),
        "LATER_SECRET\n"
    );
}

/// A read exclusion withholds the file and leaves its directory listable; a
/// read deny withholds the listing as well.
#[test]
fn a_read_exclusion_hides_the_file_and_a_read_deny_hides_the_listing_too() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let token = fixture.root.join("app/token.env");
    let code = fixture.root.join("app/main.rs");
    let key = fixture.root.join("vault/key");
    write(&token, "TOKEN_SENTINEL");
    write(&code, "CODE_SENTINEL");
    write(&key, "KEY_SENTINEL");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        read_denies: vec![fixture.root.join("vault")],
        read_exclusions: vec![format!("{}/**/*.env", fixture.root.display())],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        READ_ONLY,
        &[],
        r#"cat "$TOKEN"; cat "$CODE"; ls "$APP"; cat "$KEY"; ls "$VAULT" && echo LISTED_VAULT
           echo DONE"#,
        &[
            ("TOKEN", &token),
            ("CODE", &code),
            ("APP", &fixture.root.join("app")),
            ("KEY", &key),
            ("VAULT", &fixture.root.join("vault")),
        ],
    );

    output.assert_returned("DONE");
    output.assert_withheld("TOKEN_SENTINEL");
    output.assert_returned("CODE_SENTINEL");
    output.assert_returned("token.env");
    output.assert_withheld("KEY_SENTINEL");
    output.assert_withheld("LISTED_VAULT");
}

/// A wildcard exclusion written through a symbolic link names the same
/// files as one written with the physical path, and withholds them.
#[test]
fn a_read_exclusion_written_through_a_link_hides_the_file() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let token = fixture.root.join("app/token.env");
    let code = fixture.root.join("app/main.rs");
    write(&token, "TOKEN_SENTINEL");
    write(&code, "CODE_SENTINEL");
    let link = fixture.host.join("link");
    std::os::unix::fs::symlink(&fixture.root, &link).expect("link to the root");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        read_exclusions: vec![format!("{}/**/*.env", link.display())],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        READ_ONLY,
        &[],
        r#"cat "$TOKEN"; cat "$CODE"; echo DONE"#,
        &[("TOKEN", &token), ("CODE", &code)],
    );

    output.assert_returned("DONE");
    output.assert_returned("CODE_SENTINEL");
    output.assert_withheld("TOKEN_SENTINEL");
}

/// A one-segment wildcard exclusion withholds a file whose name holds a
/// backslash, and one whose name is not UTF-8: each is one name.
#[test]
fn a_read_exclusion_hides_a_name_with_a_backslash_and_one_that_is_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let slashed = fixture.root.join("app/a\\b.env");
    let bytes = fixture
        .root
        .join("app")
        .join(OsStr::from_bytes(b"caf\xe9.env"));
    let code = fixture.root.join("app/main.rs");
    write(&slashed, "SLASHED_SENTINEL");
    write(&bytes, "BYTES_SENTINEL");
    write(&code, "CODE_SENTINEL");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        read_exclusions: vec![format!("{}/app/*.env", fixture.root.display())],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        READ_ONLY,
        &[],
        r#"cat "$SLASHED"; cat "$BYTES"; cat "$CODE"; echo DONE"#,
        &[("SLASHED", &slashed), ("BYTES", &bytes), ("CODE", &code)],
    );

    output.assert_returned("DONE");
    output.assert_returned("CODE_SENTINEL");
    output.assert_withheld("SLASHED_SENTINEL");
    output.assert_withheld("BYTES_SENTINEL");
}

/// Grants are a union, so a caller's extra grant above a denied tree is
/// carved like a root, or it would hand back what the deny withholds.
#[test]
fn a_read_deny_is_carved_out_of_a_carved_extra_grant() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    let fixture = Fixture::new();
    let tool = fixture.host.join("tool");
    let token = tool.join("config/hosts.yml");
    let visible = tool.join("bin/visible.txt");
    write(&token, "TOOL_TOKEN_SENTINEL");
    write(&visible, "TOOL_VISIBLE_SENTINEL");
    let boundary = Boundary {
        read: vec![fixture.root.clone()],
        read_denies: vec![tool.join("config")],
        ..Boundary::default()
    };

    let output = confined(
        &boundary,
        READ_ONLY,
        &[PathGrant::read_tree(tool)],
        r#"cat "$TOKEN"; cat "$VISIBLE"; echo DONE"#,
        &[("TOKEN", &token), ("VISIBLE", &visible)],
    );

    output.assert_returned("DONE");
    output.assert_returned("TOOL_VISIBLE_SENTINEL");
    output.assert_withheld("TOOL_TOKEN_SENTINEL");
}

/// The ruleset is opened where the child will remap an inherited descriptor:
/// the collision is arranged, not left to chance. The child must receive the
/// descriptor and still be confined, which needs the ruleset moved above
/// every target before either hook runs.
#[test]
fn an_inherited_descriptor_arrives_and_the_ruleset_still_applies() {
    if !kernel_has(MINIMUM_ABI, "the read boundary") {
        return;
    }
    // Give the probe its own descriptor table. No other test can take
    // the slot between closing the probe and creating the ruleset.
    let mut command = Command::new(std::env::current_exe().expect("test binary"));
    command.env_clear().args([
        "--exact",
        "descriptor_collision",
        "--ignored",
        "--test-threads=1",
    ]);
    let outcome = Run::new(command, DEADLINE)
        .run()
        .expect("run isolated probe");
    let stdout = String::from_utf8_lossy(&outcome.stdout.bytes);
    assert!(
        matches!(outcome.end, End::Exited(status) if status.success())
            && stdout.contains("1 passed"),
        "{:?}: {stdout} {}",
        outcome.end,
        String::from_utf8_lossy(&outcome.stderr.bytes)
    );
}

#[test]
#[ignore = "run alone by the descriptor inheritance test"]
fn descriptor_collision() {
    let fixture = Fixture::new();
    let record = fixture.host.join("record");
    let secret = fixture.host.join("secret.txt");
    write(&record, "CREDENTIAL_SENTINEL");
    write(&secret, "HOST_SENTINEL");
    let credential = std::fs::File::open(&record).expect("open the credential");
    let compiled = Boundary::default()
        .grants(Extra {
            carved: &runtime(),
            uncarved: &devices(READ_ONLY),
        })
        .expect("compile the boundary");
    // The lowest free number now is the one the ruleset will take.
    let target = {
        let probe = std::fs::File::open("/dev/null").expect("open a probe");
        probe.as_raw_fd()
    };
    // `bash`, because `dash` accepts only a one-digit descriptor in a
    // redirection.
    let mut command = script(
        "/bin/bash",
        &format!(r#"cat <&{target}; echo; cat "$RECORD"; cat "$SECRET"; echo DONE"#),
        &[("RECORD", &record), ("SECRET", &secret)],
    );

    let ruleset = Ruleset::new(&compiled.grants, READ_ONLY).expect("build the ruleset");
    let occupied = std::fs::read_link(format!("/proc/self/fd/{target}")).expect("occupied target");
    assert!(
        occupied.to_string_lossy().contains("landlock"),
        "{occupied:?}"
    );
    ruleset
        .inherit(&[Inherited {
            source: Arc::new(credential),
            target,
        }])
        .confine(&mut command)
        .expect("attach the ruleset");
    let output = finish(command);

    output.assert_returned("DONE");
    // Read once, from the descriptor; the path itself stays unreadable.
    assert_eq!(
        output.stdout.matches("CREDENTIAL_SENTINEL").count(),
        1,
        "stdout={:?} stderr={:?}",
        output.stdout,
        output.stderr
    );
    output.assert_withheld("HOST_SENTINEL");
}

/// The same missing path named by the caller itself is refused, not dropped.
#[test]
fn a_missing_named_grant_is_refused_when_the_ruleset_opens() {
    if !kernel_has(MINIMUM_ABI, "a ruleset") {
        return;
    }
    let fixture = Fixture::new();
    let missing = fixture.root.join("named-missing");

    let error = Ruleset::new(&[PathGrant::read_tree(missing.clone())], READ_ONLY)
        .expect_err("a missing named grant must be refused");

    assert!(
        matches!(&error, Error::Io { path, .. } if *path == missing),
        "got {error:?}"
    );
    assert!(error.to_string().contains("open landlock grant"), "{error}");
}

/// Under a scope that leaves writes alone, a write grant would promise a
/// boundary the ruleset does not hold.
#[test]
fn a_write_grant_needs_a_scope_that_confines_writes() {
    if !kernel_has(WRITE_ABI, "the write boundary") {
        return;
    }
    let fixture = Fixture::new();
    let (tree, file) = (fixture.root.join("state"), fixture.root.join("file"));
    std::fs::create_dir(&tree).expect("a write root");
    write(&file, "x");

    for grant in [
        PathGrant::write_tree(tree.clone()),
        PathGrant::write_only_tree(tree.clone()),
        PathGrant::write_file(file.clone()),
        PathGrant::write_only_file(file.clone()),
    ] {
        let grants = [PathGrant::read_tree(fixture.root.clone()), grant];
        for deny_tcp in [false, true] {
            let scope = Scope {
                confine_writes: false,
                deny_tcp,
            };
            let error = Ruleset::new(&grants, scope).expect_err("the scope leaves writes open");
            assert!(
                matches!(&error, Error::UnconfinedWrite { path } if *path == grants[1].path),
                "got {error:?}"
            );
            assert_eq!(error.kind(), cw_base::Kind::Refused);
        }
        Ruleset::new(&grants, WRITE_CONFINED).expect("a scope that confines writes takes it");
    }
}

/// A relative grant would be opened against the working directory, which
/// the crate does not read.
#[test]
fn a_relative_grant_is_refused_when_the_ruleset_opens() {
    if !kernel_has(MINIMUM_ABI, "a ruleset") {
        return;
    }
    let relative = PathBuf::from("etc");

    let error = Ruleset::new(&[PathGrant::read_tree(relative.clone())], READ_ONLY)
        .expect_err("a relative grant must be refused");

    assert!(
        matches!(&error, Error::Relative { path, .. } if *path == relative),
        "got {error:?}"
    );
}
