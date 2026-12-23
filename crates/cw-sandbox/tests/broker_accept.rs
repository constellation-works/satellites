//! The server while its process is out of descriptors, in a binary of its
//! own: the limit the test lowers is this whole process's, and any other test
//! in it would feel it.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]
#![expect(
    unsafe_code,
    reason = "descriptor fixture: sets this process's limit and reads its processor time"
)]

use cw_sandbox::broker::{Closed, Handler, Limits, Refusal, Request, RunSocket, Server};
use std::io::{self, Read as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// What the server told its handler.
#[derive(Default)]
struct Log {
    failed: Mutex<Vec<Option<i32>>>,
    closed: Mutex<Vec<Closed>>,
}

impl Log {
    fn failures(&self) -> Vec<Option<i32>> {
        self.failed.lock().expect("failed").clone()
    }
}

impl Handler for Log {
    fn call(&self, _request: Request) -> Vec<u8> {
        Vec::new()
    }

    fn refusal(&self, _refusal: Refusal) -> Vec<u8> {
        Vec::new()
    }

    fn closed(&self, closed: Closed) {
        self.closed.lock().expect("closed").push(closed);
    }

    fn accept_failed(&self, error: io::Error) {
        self.failed
            .lock()
            .expect("failed")
            .push(error.raw_os_error());
        // A panic here is dropped: the server goes on.
        panic!("a handler that panics on a failed accept");
    }
}

/// Lower the number of descriptors this process may hold.
fn limit_descriptors(count: libc::rlim_t) {
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `limit` is live for both calls.
    unsafe {
        assert_eq!(libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit), 0);
        limit.rlim_cur = count;
        assert_eq!(libc::setrlimit(libc::RLIMIT_NOFILE, &raw const limit), 0);
    }
}

/// Every descriptor this process may still open.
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

/// The processor time this process has used.
fn processor_time() -> Duration {
    // SAFETY: all-zero is a valid `rusage`, and it is live for the call.
    let usage = unsafe {
        let mut usage: libc::rusage = std::mem::zeroed();
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, &raw mut usage), 0);
        usage
    };
    [usage.ru_utime, usage.ru_stime]
        .iter()
        .map(|time| {
            Duration::from_secs(u64::try_from(time.tv_sec).expect("seconds"))
                + Duration::from_micros(u64::try_from(time.tv_usec).expect("microseconds"))
        })
        .sum()
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// A server that cannot take a connection says so once, does not turn at
/// full speed meanwhile, and takes connections again when it can. It says so
/// again the next time.
#[test]
fn a_server_out_of_descriptors_reports_it_once_and_goes_on() {
    use std::os::unix::fs::PermissionsExt as _;

    const WATCHED: Duration = Duration::from_millis(600);
    limit_descriptors(128);
    // Short, because the temporary directory a host configures can be too
    // long for a socket address.
    let root = tempfile::Builder::new()
        .prefix("cwb")
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/tmp")
        .expect("short broker test root");
    let socket = RunSocket::create(&root.path().join("broker")).expect("run socket");
    let log = Arc::new(Log::default());
    let server = Server::bind(socket, Arc::clone(&log) as _, Limits::default()).expect("bind");
    // Every connection the server takes is closed at once.
    server.refuse_all();
    let connect = || {
        let stream = UnixStream::connect(server.socket()).expect("connect");
        // Darwin refuses a timeout once the peer has closed, and the server
        // may have by now. A read then ends at once and needs none.
        match stream.set_read_timeout(Some(Duration::from_secs(20))) {
            Err(error) if error.raw_os_error() == Some(libc::EINVAL) => {}
            set => set.expect("read timeout"),
        }
        stream
    };
    let ends = |mut stream: UnixStream| {
        assert_eq!(stream.read(&mut [0u8; 1]).expect("a close"), 0);
    };

    for round in 1..=2 {
        let mut held = take_all_descriptors();
        // The one the client needs, so the server has none for its end.
        drop(held.pop());
        let waiting = connect();
        wait_until("the server reported no failure", || {
            log.failures().len() >= round
        });
        let before = processor_time();

        thread::sleep(WATCHED);

        let used = processor_time() - before;
        assert_eq!(log.failures(), vec![Some(libc::EMFILE); round]);
        assert!(used < WATCHED / 3, "the server is turning: {used:?}");

        drop(held);
        ends(waiting);
        ends(connect());
    }
    // Linux kept the connection that waited, and the server took it. macOS
    // closed it.
    let taken = if cfg!(target_os = "linux") { 4 } else { 2 };
    assert_eq!(
        *log.closed.lock().expect("closed"),
        vec![Closed::NoAnchor; taken]
    );
    server.shutdown().expect("shutdown");
}
