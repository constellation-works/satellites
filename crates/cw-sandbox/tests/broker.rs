//! The broker against a real sandbox, through the public API.
//!
//! The sandbox tests bind a server, start a real sandbox and run this test binary
//! again inside it as the peer: `sandbox-exec` on macOS, where the anchor is
//! the sandbox process, and a pid namespace made by `unshare` on Linux,
//! where the anchor is the namespace. The peer plays one scripted scenario
//! and prints what it saw. The test asserts on that and on what the handler
//! was told. With `test-support`, a test can also be its own peer.
//!
//! A host that cannot start the sandbox prints a visible `SKIP:` line and
//! the test passes. With `CW_SANDBOX_REQUIRE_PEER_SANDBOX=1`, as both CI
//! jobs set it, that is a failure instead (STD-04 R8, R10).

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    clippy::disallowed_methods,
    reason = "sandbox fixture: starts the real sandbox, reads the variables that carry a \
              scenario to the peer inside it, and plants the file a bind must trip over"
)]

use cw_sandbox::Error;
use cw_sandbox::broker::{
    Anchor, Closed, ExchangeError, Handler, Limits, Refusal, Request, RunSocket, Server, Timing,
    exchange,
};
use std::io::{self, Read as _, Write as _};
#[cfg(feature = "test-support")]
use std::os::fd::AsFd as _;
use std::os::fd::{FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(feature = "test-support")]
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The request cap of the oversized test.
const CAP: u32 = 16;

/// Longer than any peer here needs; a hung peer fails its test.
const DEADLINE: Duration = Duration::from_secs(30);

/// The request deadline of the tests that let it pass.
const REQUEST: Duration = Duration::from_millis(250);

/// Set to `1` in CI so a host that cannot start the sandbox fails these
/// tests instead of skipping them.
const REQUIRE: &str = "CW_SANDBOX_REQUIRE_PEER_SANDBOX";

/// Carries the scenario's name to the peer.
const SCENARIO: &str = "CW_SANDBOX_TEST_SCENARIO";

/// How long a fixture waits for something the server does on another thread.
const SETTLE: Duration = Duration::from_secs(10);

/// Carries the socket's path to the peer.
const SOCKET: &str = "CW_SANDBOX_TEST_SOCKET";

/// A handler that answers `echo:<body>` and keeps what it was handed and
/// told. Three bodies are special: `panic` panics, `wait` returns when the
/// call is cancelled, and `hold` returns when the test releases it.
#[derive(Default)]
struct Recording {
    /// When set, `refusal` and `closed` panic after they record.
    callbacks_panic: AtomicBool,
    /// When set, `watcher_failed` panics after it records.
    watcher_failed_panics: AtomicBool,
    calls: Mutex<Vec<(Vec<u8>, u32)>>,
    cancelled: AtomicBool,
    closed: Mutex<Vec<Closed>>,
    refusals: Mutex<Vec<Refusal>>,
    watcher_failures: Mutex<Vec<(u32, Option<i32>)>>,
    released: AtomicBool,
}

impl Recording {
    fn bodies(&self) -> Vec<String> {
        self.calls()
            .iter()
            .map(|(body, _pid)| String::from_utf8_lossy(body).into_owned())
            .collect()
    }

    fn calls(&self) -> Vec<(Vec<u8>, u32)> {
        self.calls.lock().expect("calls").clone()
    }

    fn closed(&self) -> Vec<Closed> {
        self.closed.lock().expect("closed").clone()
    }

    fn refusals(&self) -> Vec<Refusal> {
        self.refusals.lock().expect("refusals").clone()
    }

    #[cfg(feature = "test-support")]
    fn watcher_failures(&self) -> Vec<(u32, Option<i32>)> {
        self.watcher_failures
            .lock()
            .expect("watcher_failures")
            .clone()
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }

    /// Wait until `ready` holds for what the handler has recorded.
    fn wait_for(&self, what: &str, ready: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + SETTLE;
        while !ready(self) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}: calls {:?}, closed {:?}",
                self.bodies(),
                self.closed()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Handler for Recording {
    fn call(&self, request: Request) -> Vec<u8> {
        let Request {
            body,
            peer_pid,
            cancelled,
            ..
        } = request;
        self.calls
            .lock()
            .expect("calls")
            .push((body.clone(), peer_pid));
        assert_ne!(body, b"panic", "the fixture handler was asked to panic");
        let until = match body.as_slice() {
            b"wait" => Some(&*cancelled),
            b"hold" => Some(&self.released),
            _ => None,
        };
        if let Some(flag) = until {
            let deadline = Instant::now() + SETTLE;
            while !flag.load(Ordering::SeqCst) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        if cancelled.load(Ordering::SeqCst) {
            self.cancelled.store(true, Ordering::SeqCst);
        }
        [b"echo:".as_slice(), &body].concat()
    }

    fn refusal(&self, refusal: Refusal) -> Vec<u8> {
        self.refusals.lock().expect("refusals").push(refusal);
        assert!(
            !self.callbacks_panic.load(Ordering::SeqCst),
            "the fixture handler was asked to panic in refusal"
        );
        match refusal {
            Refusal::Busy { .. } => b"busy".to_vec(),
            Refusal::TooLarge { .. } => b"too-large".to_vec(),
        }
    }

    fn closed(&self, closed: Closed) {
        self.closed.lock().expect("closed").push(closed);
        assert!(
            !self.callbacks_panic.load(Ordering::SeqCst),
            "the fixture handler was asked to panic in closed"
        );
    }

    fn watcher_failed(&self, pid: u32, error: io::Error) {
        self.watcher_failures
            .lock()
            .expect("watcher_failures")
            .push((pid, error.raw_os_error()));
        assert!(
            !self.watcher_failed_panics.load(Ordering::SeqCst),
            "the fixture handler was asked to panic in watcher_failed"
        );
    }
}

/// A bound server, its handler, and the root its run directory is under.
struct Running {
    server: Server,
    handler: Arc<Recording>,
    root: tempfile::TempDir,
}

impl Running {
    fn start(limits: Limits) -> Self {
        let root = short_root();
        let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
        let handler = Arc::new(Recording::default());
        let server = Server::bind(socket, Arc::clone(&handler) as Arc<dyn Handler>, limits)
            .expect("bind the broker");
        Self {
            server,
            handler,
            root,
        }
    }

    /// Wait until the first call is running, then let the peer go on. A
    /// peer that closed its first connection, or exited, before a worker
    /// had read it would have sent a request macOS cannot read.
    fn open_gate(&self) {
        self.handler
            .wait_for("the first call", |handler| !handler.calls().is_empty());
        std::fs::write(gate(self.server.socket()), b"").expect("open the gate");
    }

    /// Name `sandbox` as the one peers must be inside.
    fn anchor(&self, sandbox: &Sandboxed) {
        let anchor = Anchor::for_sandbox(sandbox.pid()).expect("anchor the sandbox");
        self.server.anchor(anchor);
    }

    /// Name this test process, so that it can be its own peer.
    #[cfg(feature = "test-support")]
    fn anchor_self(&self) {
        let anchor = Anchor::for_ancestor(std::process::id()).expect("test process");
        self.server.anchor(anchor);
    }
}

/// This test binary, running one scenario inside a real sandbox. Dropping it
/// kills whatever is left of the sandbox.
struct Sandboxed(Child);

impl Sandboxed {
    fn start(scenario: &str, socket: &Path) -> Self {
        Self::start_with(scenario, socket, Stdio::piped())
    }

    /// Start the peer with `input` as its standard input.
    fn start_with(scenario: &str, socket: &Path, input: Stdio) -> Self {
        let binary = std::env::current_exe().expect("the test binary's path");
        let child = sandbox(&binary)
            .args(["--exact", "sandboxed_peer", "--ignored", "--nocapture"])
            .env_clear()
            .env(SCENARIO, scenario)
            .env(SOCKET, socket)
            .stdin(input)
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the sandbox");
        Self(child)
    }

    /// The pid of the sandbox process this test spawned.
    fn pid(&self) -> u32 {
        self.0.id()
    }

    /// Close the peer's input, wait for the sandbox to end and return the
    /// outcome the peer printed.
    fn outcome(&mut self) -> String {
        drop(self.0.stdin.take());
        let deadline = Instant::now() + DEADLINE;
        while self.0.try_wait().expect("wait for the sandbox").is_none() {
            assert!(
                Instant::now() < deadline,
                "the sandboxed peer outlived its deadline"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut output = String::new();
        self.0
            .stdout
            .take()
            .expect("the peer's output")
            .read_to_string(&mut output)
            .expect("read the peer's output");
        output
            .lines()
            .find_map(|line| line.strip_prefix("OUTCOME:"))
            .unwrap_or_else(|| panic!("the peer printed no outcome: {output}"))
            .to_owned()
    }
}

impl Drop for Sandboxed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The sandbox, about to run `program`: a Seatbelt profile that allows
/// everything, since the broker's anchor on macOS is the sandbox process and
/// not what the profile denies.
#[cfg(target_os = "macos")]
fn sandbox(program: &Path) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", "(version 1)(allow default)"])
        .arg(program);
    command
}

/// The sandbox, about to run `program`: a new pid namespace with `program`
/// as its leader, in a user namespace that maps this user to itself, so no
/// privilege is needed and the peer keeps the server's user id.
#[cfg(target_os = "linux")]
fn sandbox(program: &Path) -> Command {
    let mut command = Command::new("/usr/bin/unshare");
    command
        .args([
            "--user",
            "--map-current-user",
            "--pid",
            "--fork",
            "--kill-child",
        ])
        .arg(program);
    command
}

/// Whether this host can start the sandbox. When it cannot: a failure under
/// [`REQUIRE`], and otherwise a `SKIP:` line and `false`.
fn sandbox_or_skip(test: &str) -> bool {
    let probe = sandbox(Path::new("/usr/bin/true"))
        .stdin(Stdio::null())
        .output();
    let detail = match probe {
        Ok(output) if output.status.success() => return true,
        Ok(output) => format!(
            "the sandbox probe failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(error) => format!("the sandbox probe could not start: {error}"),
    };
    assert!(
        std::env::var_os(REQUIRE).is_none_or(|value| value != "1"),
        "{test}: {detail}, and {REQUIRE}=1"
    );
    // Written past the test harness capture, so the skip shows in any run.
    let _written = writeln!(
        io::stderr(),
        "SKIP: {test}: {detail}; set {REQUIRE}=1 to fail instead of skipping"
    );
    false
}

/// A stream socket that is not connected yet, for a peer to connect.
fn unconnected() -> OwnedFd {
    #[cfg(target_os = "linux")]
    let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
    #[cfg(target_os = "macos")]
    let kind = libc::SOCK_STREAM;
    // SAFETY: socket returns a new descriptor, or -1.
    let descriptor = unsafe { libc::socket(libc::AF_UNIX, kind, 0) };
    assert!(descriptor >= 0, "socket: {}", io::Error::last_os_error());
    // SAFETY: descriptor is open and nothing else owns it.
    let owned = unsafe { OwnedFd::from_raw_fd(descriptor) };
    #[cfg(target_os = "macos")]
    // SAFETY: owned keeps the descriptor live and F_SETFD takes an integer.
    assert_eq!(
        unsafe { libc::fcntl(descriptor, libc::F_SETFD, libc::FD_CLOEXEC) },
        0
    );
    owned
}

/// A root for a test's broker directory, which the test names beneath it so
/// that it is created private. Short, because the temporary directory a host
/// configures can be too long for a socket address. Owner-only (`0700`)
/// whatever the umask.
fn short_root() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt as _;
    let root = tempfile::Builder::new()
        .prefix("cwb")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .expect("short broker test root");
    std::fs::set_permissions(root.path(), std::fs::Permissions::from_mode(0o700))
        .expect("private broker test root");
    root
}

/// The default limits, with the ones a test sets.
fn limits(set: impl FnOnce(&mut Limits)) -> Limits {
    let mut limits = Limits::default();
    set(&mut limits);
    limits
}

/// One exchange, as the string a test compares: the response, or `closed`
/// when the server closed the connection without one.
fn ask(socket: &Path, body: &[u8]) -> String {
    let timing = Timing::new(Duration::from_secs(10), 1 << 20)
        .deadline(Instant::now() + Duration::from_secs(20));
    match exchange(socket, body, timing) {
        Ok(response) => String::from_utf8_lossy(&response.body).into_owned(),
        Err(ExchangeError::Read(read) | ExchangeError::Send { read, .. }) if is_close(&read) => {
            "closed".to_owned()
        }
        Err(error) => format!("error: {error:?}"),
    }
}

fn connect(socket: &Path) -> UnixStream {
    let stream = UnixStream::connect(socket).expect("connect to the broker");
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("read timeout");
    stream
}

/// Connect the unconnected socket this process was given as its standard
/// input to the server at `socket`.
fn connect_inherited(socket: &Path) -> UnixStream {
    // SAFETY: all-zero is a valid `sockaddr_un`.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    address.sun_family = libc::sa_family_t::try_from(libc::AF_UNIX).expect("address family");
    #[cfg(target_os = "macos")]
    {
        address.sun_len = u8::try_from(size_of_val(&address)).expect("address length");
    }
    let path = socket.as_os_str().as_bytes();
    assert!(path.len() < address.sun_path.len(), "a short socket path");
    for (slot, byte) in address.sun_path.iter_mut().zip(path) {
        *slot = libc::c_char::from_ne_bytes([*byte]);
    }
    let length = libc::socklen_t::try_from(size_of_val(&address)).expect("address length");
    // SAFETY: descriptor 0 is the socket the test passed down; `address` is
    // initialized and `length` is its size.
    let connected = unsafe { libc::connect(0, (&raw const address).cast(), length) };
    assert_eq!(connected, 0, "connect: {}", io::Error::last_os_error());
    // SAFETY: descriptor 0 is open and nothing else in this process uses it.
    let stream = unsafe { UnixStream::from_raw_fd(0) };
    stream
        .set_read_timeout(Some(Duration::from_secs(20)))
        .expect("read timeout");
    stream
}

/// Whether a read failed because the other end closed. A socket closed with
/// unread input reports a reset on Linux.
fn is_close(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::UnexpectedEof
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::BrokenPipe
            | io::ErrorKind::NotConnected
    )
}

/// Read one response frame from `stream`, as [`ask`] reports one.
fn reply(stream: &mut UnixStream) -> String {
    let mut header = [0u8; 4];
    let read = stream.read_exact(&mut header).and_then(|()| {
        let mut body = vec![0u8; u32::from_be_bytes(header) as usize];
        stream.read_exact(&mut body).map(|()| body)
    });
    match read {
        Ok(body) => String::from_utf8_lossy(&body).into_owned(),
        Err(error) if is_close(&error) => "closed".to_owned(),
        Err(error) => format!("error: {error:?}"),
    }
}

/// Write `body` to `stream` as one request frame.
fn send(stream: &mut UnixStream, body: &[u8]) {
    let length = u32::try_from(body.len()).expect("a short test body");
    stream
        .write_all(&length.to_be_bytes())
        .and_then(|()| stream.write_all(body))
        .expect("send a request");
}

/// The file a peer waits for before it closes its first connection. It is
/// beside the broker directory, three levels above the socket.
fn gate(socket: &Path) -> PathBuf {
    socket
        .ancestors()
        .nth(3)
        .expect("the test root above the socket")
        .join("gate")
}

/// Wait in the peer until the test opens the gate.
fn await_gate(socket: &Path) {
    let gate = gate(socket);
    let deadline = Instant::now() + SETTLE * 2;
    while !gate.exists() {
        assert!(Instant::now() < deadline, "the test never opened the gate");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Fill the server's one worker and its one queued place, ask a third time,
/// and return the third answer with the two connections still open.
fn fill(socket: &Path, first: &[u8], second: &[u8]) -> (UnixStream, UnixStream, String) {
    let mut running = connect(socket);
    send(&mut running, first);
    let mut queued = connect(socket);
    send(&mut queued, second);
    // Connections are admitted in the order they were made, so an answer to
    // this one shows the two before it were authenticated and admitted.
    let third = ask(socket, b"third");
    (running, queued, third)
}

/// Send a frame a byte at a time, never completing it, and report how long
/// the server took to close the connection.
fn trickle(socket: &Path) -> String {
    let started = Instant::now();
    let mut stream = connect(socket);
    let mut writer = stream
        .try_clone()
        .expect("a second handle on the connection");
    let closed = AtomicBool::new(false);
    let seen = std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut wire = 4000u32.to_be_bytes().to_vec();
            wire.extend_from_slice(&[b'x'; 2000]);
            for byte in wire {
                if closed.load(Ordering::SeqCst) || writer.write_all(&[byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let seen = reply(&mut stream);
        closed.store(true, Ordering::SeqCst);
        seen
    });
    format!("{seen}|{}", started.elapsed().as_millis())
}

/// Ask an anchored server with these limits twice, then once more after it
/// was told to refuse all.
#[cfg(feature = "test-support")]
fn serves_twice_then_refuses(limits: Limits) {
    let running = Running::start(limits);
    running.anchor_self();
    let socket = running.server.socket();

    assert_eq!(ask(socket, b"first"), "echo:first");
    assert_eq!(ask(socket, b"second"), "echo:second");
    assert_eq!(running.handler.closed(), []);

    running.server.refuse_all();
    assert_eq!(ask(socket, b"refused"), "closed");
    assert_eq!(running.handler.closed(), [Closed::NoAnchor]);
    assert_eq!(running.handler.bodies(), ["first", "second"]);
}

/// The peer's half of every test here. Run on its own it has nothing to do.
#[test]
#[ignore = "the peer half of these tests: it runs inside the sandbox they start"]
fn sandboxed_peer() {
    let (Some(scenario), Some(socket)) = (std::env::var_os(SCENARIO), std::env::var_os(SOCKET))
    else {
        let _written = writeln!(
            io::stderr(),
            "SKIP: sandboxed_peer runs only inside a sandbox one of these tests starts"
        );
        return;
    };
    let socket = PathBuf::from(socket);
    let outcome = match scenario.to_str().expect("a scenario name") {
        "echo" => ask(&socket, b"hello"),
        "outsider" => ask(&socket, b"outsider"),
        "wait" => ask(&socket, b"wait"),
        "oversized" => ask(&socket, &[b'x'; CAP as usize + 1]),
        "linger" => {
            let _ = io::stdin().read_to_end(&mut Vec::new());
            "done".to_owned()
        }
        "incomplete" => {
            let mut stream = connect(&socket);
            stream
                .write_all(&64u32.to_be_bytes())
                .and_then(|()| stream.write_all(b"abc"))
                .expect("send part of a request");
            format!("{}|{}", reply(&mut stream), ask(&socket, b"after"))
        }
        "trickle" => format!("{}|{}", trickle(&socket), ask(&socket, b"after")),
        "busy" => {
            let (running, mut queued, third) = fill(&socket, b"wait", b"second");
            await_gate(&socket);
            // Closing the running call's connection cancels it, which frees
            // the worker for the queued one.
            drop(running);
            format!("{third}|{}", reply(&mut queued))
        }
        "busy_no_queue" => {
            let mut running = connect(&socket);
            send(&mut running, b"hold");
            await_gate(&socket);
            let second = ask(&socket, b"second");
            format!("{second}|{}", reply(&mut running))
        }
        "recheck" => {
            // The worker is held until the test releases it, so the queued
            // request is complete and unread when this process exits. The
            // queued connection is on a socket the test process made and
            // keeps: this process connects it, so it is the peer, and the
            // connection outlives it.
            let mut running = connect(&socket);
            send(&mut running, b"hold");
            let mut queued = connect_inherited(&socket);
            send(&mut queued, b"late");
            // Connections are admitted in order, so an answer to this one
            // shows the queued one was authenticated and admitted.
            let third = ask(&socket, b"third");
            await_gate(&socket);
            third
        }
        "refused" => {
            let (mut running, mut queued, third) = fill(&socket, b"hold", b"late");
            await_gate(&socket);
            // The server has been told to refuse all by now.
            let after = ask(&socket, b"after");
            format!(
                "{third}|{after}|{}|{}",
                reply(&mut running),
                reply(&mut queued)
            )
        }
        "callbacks" => {
            let (running, mut queued, third) = fill(&socket, b"wait", b"second");
            await_gate(&socket);
            drop(running);
            let second = reply(&mut queued);
            let panicked = ask(&socket, b"panic");
            let oversized = ask(&socket, &[b'x'; CAP as usize + 1]);
            format!(
                "{third}|{second}|{panicked}|{oversized}|{}",
                ask(&socket, b"last")
            )
        }
        "abandon" => {
            let (_running, queued, third) = fill(&socket, b"hold", b"late");
            drop(queued);
            // An answer to this one tells the test the connection above is
            // closed. This process stays, so the peer has not changed.
            let fourth = ask(&socket, b"fourth");
            let _ = io::stdin().read_to_end(&mut Vec::new());
            format!("{third}|{fourth}")
        }
        "panic" => [
            b"panic".as_slice(),
            b"after",
            b"panic",
            b"again",
            b"panic",
            b"last",
        ]
        .map(|body| ask(&socket, body))
        .join("|"),
        other => panic!("no scenario named {other}"),
    };
    writeln!(io::stdout(), "OUTCOME:{outcome}").expect("report the outcome");
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_serves_a_descendant_of_the_test_process() {
    if !sandbox_or_skip("test_ancestor_serves_a_descendant_of_the_test_process") {
        return;
    }
    let running = Running::start(Limits::default());
    let pid = std::process::id();
    running
        .server
        .anchor(Anchor::for_ancestor(pid).expect("test process"));
    let mut peer = Sandboxed::start("echo", running.server.socket());
    assert_eq!(peer.outcome(), "echo:hello");
    assert!(matches!(running.handler.calls().as_slice(), [(_, peer)] if *peer != pid));
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_serves_the_test_process_but_refuses_it_under_another_anchor() {
    let running = Running::start(Limits::default());
    let pid = std::process::id();
    let own = Anchor::for_ancestor(pid).expect("test process");
    running.server.anchor(own);
    assert_eq!(ask(running.server.socket(), b"self"), "echo:self");

    // Keep a different process alive until the exchange ends. A parent
    // cannot be a descendant of its child.
    let child = Command::new("/bin/cat")
        .stdin(Stdio::piped())
        .spawn()
        .expect("start child");
    let mut child = Sandboxed(child);
    let other = Anchor::for_ancestor(child.pid()).expect("live child");
    running.server.anchor(other);
    let reply = ask(running.server.socket(), b"parent");
    assert!(
        child
            .0
            .wait()
            .expect("close stdin and reap child")
            .success()
    );

    assert_eq!(reply, "closed");
    assert!(matches!(
        running.handler.closed().as_slice(),
        [Closed::Unauthenticated { pid: Some(peer), .. }] if *peer == pid
    ));
    assert_eq!(running.handler.calls(), [(b"self".to_vec(), pid)]);
    assert!(matches!(
        Anchor::for_ancestor(child.pid()),
        Err(Error::Anchor { pid: gone, .. }) if gone == child.pid()
    ));
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_serves_with_the_longest_anchor_wait() {
    let running = Running::start(limits(|limits| limits.anchor_wait = Duration::MAX));
    let mut early = connect(running.server.socket());
    send(&mut early, b"early");
    early
        .set_read_timeout(Some(Duration::from_millis(100)))
        .expect("pending timeout");
    let error = early
        .read(&mut [0])
        .expect_err("still waiting for the anchor");
    assert!(matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    ));
    early
        .set_read_timeout(Some(DEADLINE))
        .expect("reply timeout");
    running.anchor_self();
    assert_eq!(reply(&mut early), "echo:early");
    assert_eq!(running.handler.closed(), []);
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_serves_with_the_longest_request_wait() {
    serves_twice_then_refuses(limits(|limits| limits.request = Duration::MAX));
}

/// The shutdown ends both a read that waits for the rest of its request and
/// the wait of a connection that has no anchor.
#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_shutdown_interrupts_the_longest_waits() {
    let reading = Running::start(limits(|limits| {
        limits.request = Duration::MAX;
        limits.in_flight = 1;
        limits.queued = 0;
    }));
    reading.anchor_self();
    let mut partial = connect(reading.server.socket());
    partial
        .write_all(&64u32.to_be_bytes())
        .expect("send part of a request");
    // The one place is taken, so the connection above was admitted.
    assert_eq!(ask(reading.server.socket(), b"second"), "busy");

    let unanchored = Running::start(limits(|limits| limits.anchor_wait = Duration::MAX));
    let mut early = connect(unanchored.server.socket());
    send(&mut early, b"early");

    for (running, mut pending) in [(reading, partial), (unanchored, early)] {
        let Running {
            server,
            handler,
            root: _root,
        } = running;
        let (done, stopped) = mpsc::channel();
        std::thread::spawn(move || done.send(server.shutdown()));
        stopped
            .recv_timeout(SETTLE)
            .expect("shutdown must interrupt the wait")
            .expect("shut the server down");
        assert_eq!(reply(&mut pending), "closed");
        assert_eq!(handler.bodies(), [""; 0]);
        let closed = handler.closed();
        assert!(
            !closed
                .iter()
                .any(|closed| matches!(closed, Closed::HandlerPanicked { .. })),
            "no handler ran: {closed:?}"
        );
    }
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_request_that_keeps_arriving_is_closed_at_its_deadline() {
    let running = Running::start(limits(|limits| limits.request = REQUEST));
    running.anchor_self();

    let outcome = trickle(running.server.socket());

    let (seen, elapsed) = outcome.split_once('|').expect("an answer and a time");
    assert_eq!(seen, "closed", "a frame still arriving must expire");
    let elapsed = Duration::from_millis(elapsed.parse().expect("milliseconds"));
    assert!(
        elapsed >= REQUEST - Duration::from_millis(25) && elapsed < SETTLE,
        "progress must neither shorten nor extend the request: {elapsed:?}"
    );
    assert_eq!(running.handler.bodies(), [""; 0]);
}

/// A wait of zero has ended when it starts: an anchor that is already set is
/// still used, and no request is read.
#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_zero_waits_end_at_once() {
    let running = Running::start(limits(|limits| limits.anchor_wait = Duration::ZERO));
    assert_eq!(ask(running.server.socket(), b"early"), "closed");
    assert_eq!(running.handler.closed(), [Closed::NoAnchor]);
    running.anchor_self();
    assert_eq!(ask(running.server.socket(), b"anchored"), "echo:anchored");

    let running = Running::start(limits(|limits| limits.request = Duration::ZERO));
    running.anchor_self();
    assert_eq!(ask(running.server.socket(), b"late"), "closed");
    let pid = std::process::id();
    assert_eq!(
        running.handler.closed(),
        [Closed::IncompleteRequest { pid }]
    );
    assert_eq!(running.handler.bodies(), [""; 0]);
}

#[test]
fn a_peer_inside_the_sandbox_is_answered() {
    if !sandbox_or_skip("a_peer_inside_the_sandbox_is_answered") {
        return;
    }
    let running = Running::start(Limits::default());
    let mut peer = Sandboxed::start("echo", running.server.socket());
    // The peer may connect before this: it waits for the anchor.
    running.anchor(&peer);

    assert_eq!(peer.outcome(), "echo:hello");
    let calls = running.handler.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0].0, b"hello");
    assert!(
        calls[0].1 != 0 && calls[0].1 != std::process::id(),
        "the handler is told the peer's pid, not the server's: {}",
        calls[0].1
    );
    assert_eq!(running.handler.closed(), []);
    assert_eq!(running.handler.refusals(), []);
}

#[test]
fn a_peer_outside_the_sandbox_is_closed_without_a_reply() {
    if !sandbox_or_skip("a_peer_outside_the_sandbox_is_closed_without_a_reply") {
        return;
    }
    let running = Running::start(Limits::default());
    let mut inside = Sandboxed::start("linger", running.server.socket());
    running.anchor(&inside);

    // This process serves the socket and is not inside the sandbox.
    assert_eq!(ask(running.server.socket(), b"host"), "closed");
    // Neither is a process in another sandbox of the same kind.
    let mut other = Sandboxed::start("outsider", running.server.socket());
    assert_eq!(other.outcome(), "closed");

    let closed = running.handler.closed();
    assert_eq!(closed.len(), 2, "{closed:?}");
    assert!(
        matches!(
            &closed[0],
            Closed::Unauthenticated { pid: Some(pid), .. } if *pid == std::process::id()
        ),
        "{closed:?}"
    );
    assert!(
        matches!(&closed[1], Closed::Unauthenticated { pid: Some(_), .. }),
        "{closed:?}"
    );
    assert_eq!(running.handler.bodies(), [""; 0], "nothing was dispatched");
    assert_eq!(inside.outcome(), "done");
}

#[test]
fn a_connection_with_no_anchor_is_closed_without_a_reply() {
    let wait = Duration::from_millis(200);
    let running = Running::start(limits(|limits| limits.anchor_wait = wait));
    let started = Instant::now();

    assert_eq!(ask(running.server.socket(), b"early"), "closed");

    assert!(started.elapsed() >= wait, "{:?}", started.elapsed());
    assert_eq!(running.handler.closed(), [Closed::NoAnchor]);
    assert_eq!(running.handler.bodies(), [""; 0]);
}

#[test]
fn a_server_told_to_refuse_all_closes_without_waiting_for_an_anchor() {
    let running = Running::start(Limits::default());
    running.server.refuse_all();
    let started = Instant::now();

    assert_eq!(ask(running.server.socket(), b"anyone"), "closed");

    assert!(
        started.elapsed() < Limits::default().anchor_wait / 2,
        "{:?}",
        started.elapsed()
    );
    assert_eq!(running.handler.closed(), [Closed::NoAnchor]);
}

/// Refusing all does not reach back: what was admitted under the anchor is
/// still served, and nobody new is admitted.
#[test]
fn a_server_told_to_refuse_all_still_serves_what_it_had_admitted() {
    if !sandbox_or_skip("a_server_told_to_refuse_all_still_serves_what_it_had_admitted") {
        return;
    }
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    let mut peer = Sandboxed::start("refused", running.server.socket());
    running.anchor(&peer);
    // The busy answer shows the two connections before it were admitted.
    running
        .handler
        .wait_for("the queued connection", |handler| {
            handler.refusals().len() == 1
        });

    running.server.refuse_all();
    running.open_gate();
    running
        .handler
        .wait_for("the connection made afterwards", |handler| {
            handler.closed() == [Closed::NoAnchor]
        });
    running.handler.release();

    assert_eq!(peer.outcome(), "busy|closed|echo:hold|echo:late");
    assert_eq!(running.handler.bodies(), ["hold", "late"]);
    assert_eq!(running.handler.closed(), [Closed::NoAnchor]);
}

#[test]
fn an_oversized_request_is_answered_without_being_dispatched() {
    if !sandbox_or_skip("an_oversized_request_is_answered_without_being_dispatched") {
        return;
    }
    let running = Running::start(limits(|limits| limits.request_cap = CAP));
    let mut peer = Sandboxed::start("oversized", running.server.socket());
    running.anchor(&peer);

    assert_eq!(peer.outcome(), "too-large");
    assert_eq!(
        running.handler.refusals(),
        [Refusal::TooLarge {
            declared: CAP + 1,
            cap: CAP
        }]
    );
    assert_eq!(running.handler.bodies(), [""; 0]);
    assert_eq!(running.handler.closed(), []);
}

#[test]
fn a_connection_beyond_the_bound_is_answered_busy_without_being_read() {
    if !sandbox_or_skip("a_connection_beyond_the_bound_is_answered_busy_without_being_read") {
        return;
    }
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    let mut peer = Sandboxed::start("busy", running.server.socket());
    running.anchor(&peer);
    running.open_gate();

    assert_eq!(peer.outcome(), "busy|echo:second");
    assert_eq!(
        running.handler.refusals(),
        [Refusal::Busy {
            in_flight: 1,
            queued: 1
        }]
    );
    assert_eq!(
        running.handler.bodies(),
        ["wait", "second"],
        "the refused request was never read"
    );
    assert!(
        running.handler.cancelled.load(Ordering::SeqCst),
        "a peer that closes its connection cancels its call"
    );
}

#[test]
fn an_incomplete_request_is_closed_at_its_deadline() {
    if !sandbox_or_skip("an_incomplete_request_is_closed_at_its_deadline") {
        return;
    }
    let running = Running::start(limits(|limits| limits.request = REQUEST));
    let mut peer = Sandboxed::start("incomplete", running.server.socket());
    running.anchor(&peer);

    assert_eq!(peer.outcome(), "closed|echo:after");
    let calls = running.handler.calls();
    assert_eq!(running.handler.bodies(), ["after"]);
    assert_eq!(
        running.handler.closed(),
        [Closed::IncompleteRequest { pid: calls[0].1 }]
    );
}

#[test]
fn a_request_that_keeps_arriving_is_closed_at_its_deadline() {
    if !sandbox_or_skip("a_request_that_keeps_arriving_is_closed_at_its_deadline") {
        return;
    }
    let running = Running::start(limits(|limits| limits.request = REQUEST));
    let mut peer = Sandboxed::start("trickle", running.server.socket());
    running.anchor(&peer);

    let outcome = peer.outcome();
    let fields: Vec<&str> = outcome.split('|').collect();
    let [seen, elapsed, after] = fields[..] else {
        panic!("unexpected outcome: {outcome}");
    };
    assert_eq!(seen, "closed", "a frame still arriving must expire");
    let elapsed = Duration::from_millis(elapsed.parse().expect("milliseconds"));
    assert!(
        elapsed >= REQUEST - Duration::from_millis(25),
        "progress must not end the request early: {elapsed:?}"
    );
    assert!(
        elapsed < SETTLE,
        "progress must not extend the request: {elapsed:?}"
    );
    assert_eq!(after, "echo:after");
    assert_eq!(running.handler.bodies(), ["after"]);
}

#[test]
fn a_peer_that_exits_before_its_request_is_read_is_closed() {
    if !sandbox_or_skip("a_peer_that_exits_before_its_request_is_read_is_closed") {
        return;
    }
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    // This process keeps the connection the peer makes: the peer connects a
    // socket made here, so the connection outlives the peer and no process
    // is left behind to hold it.
    let kept = unconnected();
    let passed = kept.try_clone().expect("a second handle on the socket");
    let mut peer = Sandboxed::start_with("recheck", running.server.socket(), Stdio::from(passed));
    running.anchor(&peer);
    running.open_gate();

    // The peer was authenticated and admitted twice, and has now exited and
    // been reaped with its second request complete, unread, and its
    // connection still open here.
    assert_eq!(peer.outcome(), "busy");
    drop(kept.try_clone().expect("the connection is still open here"));
    running.handler.release();
    running.handler.wait_for("the second check", |handler| {
        handler
            .closed()
            .iter()
            .any(|closed| matches!(closed, Closed::PeerChanged { .. }))
    });

    let calls = running.handler.calls();
    assert_eq!(
        running.handler.bodies(),
        ["hold"],
        "a request from a peer that has exited is never dispatched"
    );
    assert_eq!(
        running
            .handler
            .closed()
            .iter()
            .filter_map(|closed| match closed {
                Closed::PeerChanged { pid, .. } => Some(*pid),
                Closed::NoAnchor
                | Closed::Unauthenticated { .. }
                | Closed::IncompleteRequest { .. }
                | Closed::HandlerPanicked { .. } => None,
            })
            .collect::<Vec<_>>(),
        [calls[0].1]
    );
}

/// A whole request from a live peer that has closed its connection: the
/// two platforms differ, and the README says so.
#[test]
fn a_peer_that_closes_before_its_request_is_read_is_served_only_on_linux() {
    if !sandbox_or_skip("a_peer_that_closes_before_its_request_is_read_is_served_only_on_linux") {
        return;
    }
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    let mut peer = Sandboxed::start("abandon", running.server.socket());
    running.anchor(&peer);
    running
        .handler
        .wait_for("the peer to close its queued connection", |handler| {
            handler.refusals().len() == 2
        });

    running.handler.release();

    // Darwin refuses a read timeout on a socket whose peer has closed, so
    // the request is never read.
    #[cfg(target_os = "macos")]
    {
        running.handler.wait_for("the close", |handler| {
            handler
                .closed()
                .iter()
                .any(|closed| matches!(closed, Closed::IncompleteRequest { .. }))
        });
        assert_eq!(running.handler.bodies(), ["hold"]);
    }
    #[cfg(target_os = "linux")]
    running.handler.wait_for("the queued call", |handler| {
        handler.bodies() == ["hold", "late"]
    });
    assert_eq!(peer.outcome(), "busy|busy");
}

#[test]
fn a_handler_that_panics_keeps_its_worker_and_its_place() {
    if !sandbox_or_skip("a_handler_that_panics_keeps_its_worker_and_its_place") {
        return;
    }
    // One worker and two places: a panic that cost either would leave a
    // later request unanswered or refused as busy.
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    let mut peer = Sandboxed::start("panic", running.server.socket());
    running.anchor(&peer);

    assert_eq!(
        peer.outcome(),
        "closed|echo:after|closed|echo:again|closed|echo:last"
    );
    let panicked = running
        .handler
        .closed()
        .iter()
        .filter(|closed| matches!(closed, Closed::HandlerPanicked { .. }))
        .count();
    assert_eq!(panicked, 3, "{:?}", running.handler.closed());
    assert_eq!(running.handler.refusals(), []);
}

#[test]
fn shutdown_cancels_a_running_call_and_removes_the_run_directory() {
    if !sandbox_or_skip("shutdown_cancels_a_running_call_and_removes_the_run_directory") {
        return;
    }
    let Running {
        server,
        handler,
        root,
    } = Running::start(Limits::default());
    let dir = server
        .socket()
        .parent()
        .expect("the run directory")
        .to_path_buf();
    let mut peer = Sandboxed::start("wait", server.socket());
    server.anchor(Anchor::for_sandbox(peer.pid()).expect("anchor the sandbox"));
    handler.wait_for("the call to start", |handler| handler.calls().len() == 1);

    server.shutdown().expect("shut the server down");

    assert_eq!(peer.outcome(), "echo:wait", "shutdown waits for the call");
    assert!(handler.cancelled.load(Ordering::SeqCst));
    assert!(!dir.exists(), "the run directory is removed");
    assert!(root.path().exists());
}

#[test]
fn shutdown_reports_a_run_directory_it_could_not_remove() {
    let Running {
        server,
        handler: _,
        root: _root,
    } = Running::start(Limits::default());
    let dir = server
        .socket()
        .parent()
        .expect("the run directory")
        .to_path_buf();
    std::fs::write(dir.join("not-ours"), b"keep").expect("a file the server did not create");

    let error = server
        .shutdown()
        .expect_err("a directory that is not empty");

    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    assert_eq!(
        std::fs::read(dir.join("not-ours")).expect("the other file"),
        b"keep"
    );
    assert!(
        !dir.join("broker.sock").exists() && !dir.join("owner").exists(),
        "what the server created is removed"
    );
}

/// The name was not bound by this attempt, so what holds it is not the
/// server's to remove.
#[test]
fn a_socket_name_that_is_taken_is_reported_and_left_in_place() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
    let dir = socket.dir().to_path_buf();
    let taken = socket.path().to_path_buf();
    std::fs::write(&taken, b"keep").expect("plant a file where the socket goes");
    let handler: Arc<dyn Handler> = Arc::new(Recording::default());

    let error = Server::bind(socket, handler, Limits::default()).expect_err("an occupied path");

    assert!(
        matches!(&error, Error::Io { path, .. } if *path == taken),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&taken).expect("the planted file"), b"keep");
    assert!(
        !dir.join("owner").exists(),
        "the owner record this attempt wrote is removed"
    );
}

#[test]
fn unusable_worker_limits_are_refused_before_binding() {
    let root = short_root();
    let handler: Arc<dyn Handler> = Arc::new(Recording::default());
    // `usize::MAX - 1` sums with one worker to `usize::MAX` without overflowing,
    // and `1 << 40` is far below that. Both used to panic or abort inside the
    // admission-channel allocation after the socket was bound. The two caps
    // are the first values the documented range refuses.
    for (in_flight, queued) in [
        (0, 1),
        (0, 0),
        (usize::MAX, 1),
        (1, usize::MAX),
        (1, usize::MAX - 1),
        (1, 1usize << 40),
        (Limits::MAX_IN_FLIGHT + 1, 0),
        (1, Limits::MAX_QUEUED + 1),
    ] {
        let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
        let dir = socket.dir().to_path_buf();
        let path = socket.path().to_path_buf();
        let limits = limits(|limits| {
            limits.in_flight = in_flight;
            limits.queued = queued;
        });

        let error =
            Server::bind(socket, Arc::clone(&handler), limits).expect_err("invalid worker limits");

        assert_eq!(error.kind(), cw_base::Kind::Refused, "{error:?}");
        assert!(
            matches!(
                error,
                Error::Limits {
                    in_flight: got_in_flight,
                    queued: got_queued,
                    ..
                } if got_in_flight == in_flight && got_queued == queued
            ),
            "{error:?}"
        );
        assert!(!path.exists(), "socket must not be bound for {limits:?}");
        assert!(!dir.exists(), "run directory must be cleaned up");
    }

    // With a file already occupying the socket path, invalid limits still fail
    // as `Error::Limits` rather than `Error::Io`, showing validation happens
    // before binding the socket or spawning threads.
    let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
    let dir = socket.dir().to_path_buf();
    let taken = socket.path().to_path_buf();
    std::fs::write(&taken, b"keep").expect("plant a file where the socket goes");
    let error = Server::bind(
        socket,
        handler,
        limits(|limits| {
            limits.in_flight = 0;
            limits.queued = 1;
        }),
    )
    .expect_err("invalid worker limits before bind");
    assert!(
        matches!(
            error,
            Error::Limits {
                in_flight: 0,
                queued: 1,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(std::fs::read(&taken).expect("the planted file"), b"keep");
    assert!(
        !dir.join("owner").exists(),
        "the owner record this attempt wrote is removed"
    );
}

/// The documented ceiling is a capacity the channel and the worker list hold.
#[test]
fn the_largest_accepted_worker_limits_bind() {
    let running = Running::start(limits(|limits| {
        limits.in_flight = Limits::MAX_IN_FLIGHT;
        limits.queued = Limits::MAX_QUEUED;
    }));
    drop(running);
}

#[test]
fn a_server_with_zero_queue_serves_one_and_refuses_a_second_busy() {
    if !sandbox_or_skip("a_server_with_zero_queue_serves_one_and_refuses_a_second_busy") {
        return;
    }
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 0;
    }));
    let mut peer = Sandboxed::start("busy_no_queue", running.server.socket());
    running.anchor(&peer);
    running.open_gate();
    running
        .handler
        .wait_for("the busy refusal", |handler| handler.refusals().len() == 1);
    running.handler.release();

    assert_eq!(peer.outcome(), "busy|echo:hold");
    assert_eq!(
        running.handler.refusals(),
        [Refusal::Busy {
            in_flight: 1,
            queued: 0
        }]
    );
    assert_eq!(running.handler.bodies(), ["hold"]);
}

/// A panic in `refusal` or `closed` is contained on the thread it happens
/// on, the accept thread included, and costs no place.
#[test]
fn a_handler_whose_callbacks_panic_keeps_the_server_serving() {
    if !sandbox_or_skip("a_handler_whose_callbacks_panic_keeps_the_server_serving") {
        return;
    }
    let running = Running::start(limits(|limits| {
        limits.request_cap = CAP;
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    running
        .handler
        .callbacks_panic
        .store(true, Ordering::SeqCst);
    let mut peer = Sandboxed::start("callbacks", running.server.socket());
    running.anchor(&peer);

    // `closed` panics on the accept thread for this process, which is
    // outside the sandbox.
    assert_eq!(ask(running.server.socket(), b"host"), "closed");
    running.open_gate();
    // Then `refusal` for a busy server on the accept thread, `call` and
    // `closed` on a worker, and `refusal` for an oversized request on a
    // worker. Each peer sees a close; the requests around them are served.
    assert_eq!(peer.outcome(), "closed|echo:second|closed|closed|echo:last");

    let closed = running.handler.closed();
    let panicked = closed
        .iter()
        .filter(|closed| matches!(closed, Closed::HandlerPanicked { .. }))
        .count();
    assert_eq!(
        panicked, 3,
        "one report for each panic but its own: {closed:?}"
    );
    assert_eq!(
        running.handler.refusals(),
        [
            Refusal::Busy {
                in_flight: 1,
                queued: 1
            },
            Refusal::TooLarge {
                declared: CAP + 1,
                cap: CAP
            }
        ]
    );
    assert_eq!(
        running.handler.bodies(),
        ["wait", "second", "panic", "last"]
    );
}

/// The socket file's own mode follows the umask: what keeps another user
/// out is the directory it is in and the one above that.
#[test]
fn a_bound_socket_is_reached_only_through_private_directories() {
    use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _};

    let running = Running::start(Limits::default());
    let socket = running.server.socket();
    let dir = socket.parent().expect("the run directory");
    let parent = dir.parent().expect("the broker directory");

    let bound = std::fs::symlink_metadata(socket).expect("the bound socket");
    assert!(bound.file_type().is_socket());
    for private in [dir, parent] {
        let mode = std::fs::symlink_metadata(private).expect("metadata").mode();
        assert_eq!(mode & 0o7777, 0o700, "{}", private.display());
    }
}

#[test]
fn a_process_that_has_exited_cannot_be_an_anchor() {
    let mut child = Command::new("/usr/bin/true")
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn true");
    let pid = child.id();
    child.wait().expect("reap true");

    let error = Anchor::for_sandbox(pid).expect_err("an exited process");

    assert!(
        matches!(error, Error::Anchor { pid: named, .. } if named == pid),
        "{error:?}"
    );
}

/// The same refusal a kernel without `CONFIG_PROC_CHILDREN` produces: no
/// namespace leader can be found beneath the process.
#[cfg(target_os = "linux")]
#[test]
fn a_process_with_no_pid_namespace_beneath_it_cannot_be_an_anchor() {
    let child = Command::new("/usr/bin/sleep")
        .arg("30")
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn sleep");

    let child = Sandboxed(child);
    let error = Anchor::for_sandbox(child.pid()).expect_err("no namespace to anchor to");

    drop(child);
    assert!(matches!(error, Error::Anchor { .. }), "{error:?}");
}

#[test]
fn a_zero_operation_timeout_is_refused_before_binding() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
    let path = socket.path().to_path_buf();
    let limits = limits(|limits| limits.operation = Duration::ZERO);
    let result = Server::bind(socket, Arc::new(Recording::default()), limits);
    assert!(matches!(result, Err(Error::Limits { .. })));
    assert!(!path.exists());
}

#[cfg(feature = "test-support")]
#[test]
fn the_watcher_handles_disconnect_and_unwind_on_one_worker() {
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 1;
    }));
    running.anchor_self();
    let socket = running.server.socket();
    let mut peer = connect(socket);
    send(&mut peer, b"wait");
    running
        .handler
        .wait_for("the handler", |handler| handler.bodies() == ["wait"]);
    drop(peer);
    running.handler.wait_for("disconnect", |handler| {
        handler.cancelled.load(Ordering::SeqCst)
    });

    assert_eq!(ask(socket, b"panic"), "closed");
    assert_eq!(ask(socket, b"after"), "echo:after");
    assert_eq!(
        running.handler.closed(),
        [Closed::HandlerPanicked {
            pid: std::process::id()
        }]
    );
}

#[cfg(feature = "test-support")]
#[expect(
    unsafe_code,
    reason = "descriptor fixture: lowers this isolated child test process's soft RLIMIT_NOFILE"
)]
fn limit_descriptors(count: libc::rlim_t) {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is initialized and live for both calls.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit), 0);
        limit.rlim_cur = count.min(limit.rlim_max);
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit), 0);
    }
}

#[cfg(feature = "test-support")]
fn take_all_descriptors() -> Vec<OwnedFd> {
    let mut held = Vec::new();
    loop {
        match io::stderr().as_fd().try_clone_to_owned() {
            Ok(descriptor) => held.push(descriptor),
            Err(error) => {
                assert_eq!(error.raw_os_error(), Some(libc::EMFILE), "{error}");
                return held;
            }
        }
    }
}

#[cfg(all(feature = "test-support", target_os = "linux"))]
#[expect(
    unsafe_code,
    reason = "probes whether this kernel attaches SO_PEERPIDFD to accepted peers"
)]
fn server_holds_peer_pidfd(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;
    let mut pidfd: libc::c_int = -1;
    let mut length = libc::socklen_t::try_from(size_of::<libc::c_int>()).unwrap_or(0);
    // SAFETY: `pidfd` and `length` describe the output buffer exactly.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&raw mut pidfd).cast(),
            &raw mut length,
        )
    };
    if rc == 0 && pidfd >= 0 {
        // SAFETY: `getsockopt` returned a fresh descriptor we close immediately.
        unsafe {
            libc::close(pidfd);
        }
        true
    } else {
        false
    }
}

#[cfg(all(feature = "test-support", not(target_os = "linux")))]
fn server_holds_peer_pidfd(_stream: &UnixStream) -> bool {
    false
}

/// Runs in an isolated subprocess so lowering `RLIMIT_NOFILE` cannot affect
/// other tests even under `cargo test`.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "child process for test_ancestor_watcher_failure_reports_and_keeps_serving"]
fn watcher_failure_child() {
    limit_descriptors(128);
    let running = Running::start(limits(|limits| {
        limits.in_flight = 1;
        limits.queued = 0;
    }));
    running.anchor_self();
    let socket = running.server.socket();
    let pid = std::process::id();

    assert_eq!(ask(socket, b"warmup"), "echo:warmup");

    let mut expected_bodies = vec!["warmup".to_owned()];
    let mut expected_failures = Vec::new();

    for (round, panic_in_callback) in [(1, false), (2, true)] {
        running
            .handler
            .watcher_failed_panics
            .store(panic_in_callback, Ordering::SeqCst);
        // Wait until the previous worker has dropped its stream, peer
        // (pidfd on Linux), anchor, and admitted place.
        assert!(
            running.server.wait_idle(SETTLE),
            "timed out waiting for server to become idle before round {round}"
        );
        let free_before = take_all_descriptors().len();
        assert!(
            free_before >= 4,
            "need headroom to admit a connection: {free_before}"
        );

        let mut failing = connect(socket);
        // The single place is taken, so `failing` has been accepted and authenticated.
        assert_eq!(ask(socket, b"probe"), "busy");

        // Wait until the accept thread has dropped the refused probe's socket:
        // only `failing`'s client end, server end, and optional Linux pidfd
        // remain open above baseline.
        let expected_free = free_before - 2 - usize::from(server_holds_peer_pidfd(&failing));
        let deadline = Instant::now() + SETTLE;
        let mut held = loop {
            let held = take_all_descriptors();
            if held.len() == expected_free {
                break held;
            }
            drop(held);
            assert!(
                Instant::now() < deadline,
                "timed out waiting for probe descriptor to close in round {round} (expected {expected_free} free, baseline {free_before})"
            );
            std::thread::sleep(Duration::from_millis(5));
        };

        // Leave exactly one free descriptor: `reauthenticate` opens at most
        // one at a time, while `io::pipe()` needs two and fails with EMFILE.
        drop(held.pop());
        send(&mut failing, b"watcher-fail");
        let answer = reply(&mut failing);
        drop(held);
        assert_eq!(answer, "closed", "round {round}");

        // Wait until the worker has dropped the failing connection and given
        // its admitted place back before sending the next request.
        assert!(
            running.server.wait_idle(SETTLE),
            "timed out waiting for server to become idle after round {round}"
        );

        let after = format!("after-{round}");
        assert_eq!(ask(socket, after.as_bytes()), format!("echo:{after}"));
        expected_bodies.push(after);
        expected_failures.push((pid, Some(libc::EMFILE)));

        assert_eq!(running.handler.bodies(), expected_bodies, "round {round}");
        assert_eq!(running.handler.closed(), [], "round {round}");
        assert_eq!(
            running.handler.watcher_failures(),
            expected_failures,
            "round {round}"
        );
    }
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_watcher_failure_reports_and_keeps_serving() {
    let binary = std::env::current_exe().expect("the test binary's path");
    let status = Command::new(binary)
        .args([
            "--exact",
            "watcher_failure_child",
            "--ignored",
            "--nocapture",
        ])
        .status()
        .expect("run watcher_failure_child");
    assert!(status.success(), "watcher_failure_child failed: {status}");
}

#[cfg(feature = "test-support")]
#[expect(
    unsafe_code,
    reason = "async-signal-safe pipe write inside CommandExt::pre_exec"
)]
fn write_one_byte(descriptor: std::os::fd::RawFd) -> io::Result<()> {
    let byte = 1u8;
    loop {
        // SAFETY: `byte` is initialized and live for the 1-byte write.
        let written = unsafe { libc::write(descriptor, (&raw const byte).cast(), 1) };
        if written == 1 {
            return Ok(());
        }
        if written == 0 {
            return Err(io::Error::from(io::ErrorKind::WriteZero));
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

#[cfg(feature = "test-support")]
#[expect(
    unsafe_code,
    reason = "async-signal-safe pipe read inside CommandExt::pre_exec"
)]
fn wait_one_byte(descriptor: std::os::fd::RawFd) -> io::Result<()> {
    let mut byte = 0u8;
    loop {
        // SAFETY: `byte` is initialized and writable for the 1-byte read.
        let read = unsafe { libc::read(descriptor, (&raw mut byte).cast(), 1) };
        if read >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// A handler return and an unwind must end the cancellation watcher by a
/// write, not by waiting for a forked child holding the pipe's write end to
/// exec.
#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_reply_arrives_while_a_forked_child_waits_to_exec() {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    struct HoldChild {
        release: Option<io::PipeWriter>,
        spawner: Option<std::thread::JoinHandle<()>>,
    }

    impl HoldChild {
        fn release(&mut self) {
            if let Some(mut release) = self.release.take() {
                let _ = release.write_all(&[1]);
            }
            if let Some(spawner) = self.spawner.take() {
                spawner.join().expect("join the forking thread");
            }
        }
    }

    impl Drop for HoldChild {
        fn drop(&mut self) {
            if let Some(mut release) = self.release.take() {
                let _ = release.write_all(&[1]);
            }
            if let Some(spawner) = self.spawner.take() {
                let _ = spawner.join();
            }
        }
    }

    struct ReleaseOnDrop(Arc<Mutex<Option<HoldChild>>>);

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            if let Ok(mut slot) = self.0.lock()
                && let Some(mut held) = slot.take()
            {
                held.release();
            }
        }
    }

    struct ForkingHandler {
        child_execd: Arc<AtomicBool>,
        held: Arc<Mutex<Option<HoldChild>>>,
        closed: Mutex<Vec<Closed>>,
        refusals: Mutex<Vec<Refusal>>,
    }

    impl Handler for ForkingHandler {
        fn call(&self, request: Request) -> Vec<u8> {
            let (mut in_hook_rx, in_hook_tx) = io::pipe().expect("in-hook pipe");
            let (release_rx, release_tx) = io::pipe().expect("release pipe");
            let in_hook_fd = in_hook_tx.as_raw_fd();
            let release_fd = release_rx.as_raw_fd();
            let child_execd = Arc::clone(&self.child_execd);
            let spawner = std::thread::spawn(move || {
                let mut command = Command::new("/usr/bin/true");
                command
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                // SAFETY: the closure calls only async-signal-safe `libc::write`,
                // `libc::read` and `io::Error::last_os_error` on raw descriptors
                // kept open by this thread until `spawn` returns.
                #[expect(
                    unsafe_code,
                    reason = "holds the forked child before exec to retain pipe descriptors"
                )]
                unsafe {
                    command.pre_exec(move || {
                        write_one_byte(in_hook_fd)?;
                        wait_one_byte(release_fd)
                    });
                }
                let mut child = command.spawn().expect("spawn forked child");
                child_execd.store(true, Ordering::SeqCst);
                drop(in_hook_tx);
                drop(release_rx);
                let status = child.wait().expect("wait for forked child");
                assert!(status.success(), "forked child failed: {status}");
            });
            *self.held.lock().expect("held") = Some(HoldChild {
                release: Some(release_tx),
                spawner: Some(spawner),
            });
            // Return only after the child is inside `pre_exec` and therefore
            // holds copies of the host's open descriptors (including the
            // watcher pipe's write end).
            let mut byte = [0u8; 1];
            in_hook_rx
                .read_exact(&mut byte)
                .expect("child reached pre_exec");
            assert_ne!(
                request.body, b"panic",
                "the fixture handler was asked to panic"
            );
            [b"echo:".as_slice(), &request.body].concat()
        }

        fn refusal(&self, refusal: Refusal) -> Vec<u8> {
            self.refusals.lock().expect("refusals").push(refusal);
            b"unexpected refusal".to_vec()
        }

        fn closed(&self, closed: Closed) {
            self.closed.lock().expect("closed").push(closed);
        }
    }

    let root = short_root();
    let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
    let child_execd = Arc::new(AtomicBool::new(false));
    let held = Arc::new(Mutex::new(None));
    let handler = Arc::new(ForkingHandler {
        child_execd: Arc::clone(&child_execd),
        held: Arc::clone(&held),
        closed: Mutex::new(Vec::new()),
        refusals: Mutex::new(Vec::new()),
    });
    let server = Server::bind(
        socket,
        Arc::clone(&handler) as Arc<dyn Handler>,
        limits(|limits| {
            limits.in_flight = 1;
            limits.queued = 0;
        }),
    )
    .expect("bind the broker");
    // Dropped before `server` on unwind so a stalled worker cannot deadlock.
    let _release_on_drop = ReleaseOnDrop(Arc::clone(&held));
    server.anchor(Anchor::for_ancestor(std::process::id()).expect("test process"));

    // Normal return: the reply must reach the client before the forked child execs.
    let timing = Timing::new(Duration::from_secs(5), 1 << 20)
        .deadline(Instant::now() + Duration::from_secs(5));
    let response = exchange(server.socket(), b"fork", timing).expect("fork exchange");
    assert_eq!(response.body, b"echo:fork");
    assert!(
        server.wait_idle(Duration::from_secs(5)),
        "timed out waiting for the fork worker to return its admitted place"
    );
    let mut child = held
        .lock()
        .expect("held")
        .take()
        .expect("forked child was held");
    let execd_before_reply = child_execd.load(Ordering::SeqCst);
    child.release();
    assert!(
        !execd_before_reply,
        "reply waited for the forked child to exec"
    );

    // Unwind: the watcher must exit and the worker must report the panic
    // before the forked child execs. A raw socket is used because a dropped
    // duplicate of the accepted stream in the child can defer EOF until exec.
    child_execd.store(false, Ordering::SeqCst);
    let mut stream = connect(server.socket());
    send(&mut stream, b"panic");
    let expected_closed = [Closed::HandlerPanicked {
        pid: std::process::id(),
    }];
    let deadline = Instant::now() + Duration::from_secs(5);
    while *handler.closed.lock().expect("closed") != expected_closed {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for HandlerPanicked: closed {:?}, refusals {:?}",
            *handler.closed.lock().expect("closed"),
            *handler.refusals.lock().expect("refusals")
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        handler.refusals.lock().expect("refusals").is_empty(),
        "unexpected refusal while waiting for HandlerPanicked"
    );
    let mut child = held
        .lock()
        .expect("held")
        .take()
        .expect("forked child was held");
    let execd_before_report = child_execd.load(Ordering::SeqCst);
    child.release();
    assert!(
        !execd_before_report,
        "unwind waited for the forked child to exec"
    );
    assert_eq!(reply(&mut stream), "closed");
    server.shutdown().expect("shut the server down");
}

#[cfg(feature = "test-support")]
#[test]
fn test_ancestor_shutdown_cancels_a_running_call() {
    let running = Running::start(Limits::default());
    running.anchor_self();
    let Running {
        server,
        handler,
        root: _root,
    } = running;
    let socket = server.socket().to_path_buf();
    let client = std::thread::spawn(move || ask(&socket, b"wait"));
    handler.wait_for("the call to start", |handler| handler.calls().len() == 1);

    server.shutdown().expect("shut the server down");

    assert_eq!(client.join().expect("client"), "echo:wait");
    assert!(handler.cancelled.load(Ordering::SeqCst));
}
