//! The broker against a real sandbox, through the public API.
//!
//! Each test binds a server, starts a real sandbox and runs this test binary
//! again inside it as the peer: `sandbox-exec` on macOS, where the anchor is
//! the sandbox process, and a pid namespace made by `unshare` on Linux,
//! where the anchor is the namespace. The peer plays one scripted scenario
//! and prints what it saw. The test asserts on that and on what the handler
//! was told.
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
    Anchor, Closed, ExchangeError, Handler, Limits, Refusal, RunSocket, Server, Timing, exchange,
};
use std::io::{self, Read as _, Write as _};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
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
    calls: Mutex<Vec<(Vec<u8>, u32)>>,
    cancelled: AtomicBool,
    closed: Mutex<Vec<Closed>>,
    refusals: Mutex<Vec<Refusal>>,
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

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
    }

    /// Wait until `ready` holds for what the handler has recorded.
    fn wait_for(&self, what: &str, ready: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + SETTLE;
        while !ready(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Handler for Recording {
    fn call(&self, body: Vec<u8>, peer_pid: u32, cancelled: Arc<AtomicBool>) -> Vec<u8> {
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
        match refusal {
            Refusal::Busy { .. } => b"busy".to_vec(),
            Refusal::TooLarge { .. } => b"too-large".to_vec(),
        }
    }

    fn closed(&self, closed: Closed) {
        self.closed.lock().expect("closed").push(closed);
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

    /// Name `sandbox` as the one peers must be inside.
    fn anchor(&self, sandbox: &Sandboxed) {
        let anchor = Anchor::for_sandbox(sandbox.pid()).expect("anchor the sandbox");
        self.server.anchor(anchor);
    }
}

/// This test binary, running one scenario inside a real sandbox. Dropping it
/// kills whatever is left of the sandbox.
struct Sandboxed(Child);

impl Sandboxed {
    fn start(scenario: &str, socket: &Path) -> Self {
        let binary = std::env::current_exe().expect("the test binary's path");
        let child = sandbox(&binary)
            .args(["--exact", "sandboxed_peer", "--ignored", "--nocapture"])
            .env_clear()
            .env(SCENARIO, scenario)
            .env(SOCKET, socket)
            .stdin(Stdio::piped())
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

/// A root for a test's broker directory, which the test names beneath it so
/// that it is created private. Short, because the temporary directory a host
/// configures can be too long for a socket address.
fn short_root() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("cwb")
        .tempdir_in("/tmp")
        .expect("short broker test root")
}

/// One exchange, as the string a test compares: the response, or `closed`
/// when the server closed the connection without one.
fn ask(socket: &Path, body: &[u8]) -> String {
    let timing = Timing {
        operation: Duration::from_secs(10),
        deadline: Some(Instant::now() + Duration::from_secs(20)),
        response_cap: 1 << 20,
    };
    match exchange(socket, body, timing) {
        Ok(response) => String::from_utf8_lossy(&response).into_owned(),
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
            // Closing the running call's connection cancels it, which frees
            // the worker for the queued one.
            drop(running);
            format!("{third}|{}", reply(&mut queued))
        }
        "recheck" => {
            // The queued request is complete and unread when this process
            // exits: the worker is held until the test releases it. Another
            // process keeps the connection open meanwhile, as a peer that
            // hands its descriptor on would.
            let (_running, queued, third) = fill(&socket, b"hold", b"late");
            #[expect(
                clippy::zombie_processes,
                reason = "the holder must outlive this process, which is the case under test"
            )]
            let _holder = Command::new("/bin/sleep")
                .arg("5")
                .stdin(Stdio::from(OwnedFd::from(queued)))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("start the process that keeps the connection");
            third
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
    let running = Running::start(Limits {
        anchor_wait: wait,
        ..Limits::default()
    });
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

#[test]
fn an_oversized_request_is_answered_without_being_dispatched() {
    if !sandbox_or_skip("an_oversized_request_is_answered_without_being_dispatched") {
        return;
    }
    let running = Running::start(Limits {
        request_cap: CAP,
        ..Limits::default()
    });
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
    let running = Running::start(Limits {
        in_flight: 1,
        queued: 1,
        ..Limits::default()
    });
    let mut peer = Sandboxed::start("busy", running.server.socket());
    running.anchor(&peer);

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
    let running = Running::start(Limits {
        request: REQUEST,
        ..Limits::default()
    });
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
    let running = Running::start(Limits {
        request: REQUEST,
        ..Limits::default()
    });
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
    let running = Running::start(Limits {
        in_flight: 1,
        queued: 1,
        ..Limits::default()
    });
    let mut peer = Sandboxed::start("recheck", running.server.socket());
    running.anchor(&peer);

    // The peer was authenticated and admitted twice, and has now exited with
    // its second request complete, unread, and its connection still open in
    // another process.
    assert_eq!(peer.outcome(), "busy");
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
    let running = Running::start(Limits {
        in_flight: 1,
        queued: 1,
        ..Limits::default()
    });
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
    let running = Running::start(Limits {
        in_flight: 1,
        queued: 1,
        ..Limits::default()
    });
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

    server.shutdown();

    assert_eq!(peer.outcome(), "echo:wait", "shutdown waits for the call");
    assert!(handler.cancelled.load(Ordering::SeqCst));
    assert!(!dir.exists(), "the run directory is removed");
    assert!(root.path().exists());
}

#[test]
fn a_socket_that_cannot_be_bound_leaves_no_run_directory() {
    let root = short_root();
    let socket = RunSocket::create(&root.path().join("run")).expect("run socket");
    let dir = socket.dir().to_path_buf();
    std::fs::write(socket.path(), b"").expect("plant a file where the socket goes");
    let handler: Arc<dyn Handler> = Arc::new(Recording::default());

    let error = Server::bind(socket, handler, Limits::default()).expect_err("an occupied path");

    assert!(matches!(error, Error::Io { .. }), "{error:?}");
    assert!(!dir.exists(), "a failed bind removes the run directory");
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
    let mut child = Command::new("/usr/bin/sleep")
        .arg("30")
        .stdin(Stdio::null())
        .spawn()
        .expect("spawn sleep");

    let error = Anchor::for_sandbox(child.id()).expect_err("no namespace to anchor to");

    let _ = child.kill();
    let _ = child.wait();
    assert!(matches!(error, Error::Anchor { .. }), "{error:?}");
}
