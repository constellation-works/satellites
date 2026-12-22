//! The client's side against servers that misbehave: what `exchange`
//! reports, and that its deadline bounds the whole exchange.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]

use cw_sandbox::broker::{ExchangeError, Timing, exchange};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const RESPONSE: &[u8] = b"a response long enough to still be arriving at the deadline";

/// A listener on a short path, and the directory that holds it.
fn listener() -> (UnixListener, PathBuf, tempfile::TempDir) {
    // The temporary directory a host configures can be too long for a
    // socket address.
    let dir = tempfile::Builder::new()
        .prefix("cwb")
        .tempdir_in("/tmp")
        .expect("short test root");
    let socket = dir.path().join("broker.sock");
    let listener = UnixListener::bind(&socket).expect("bind the stand-in server");
    (listener, socket, dir)
}

fn frame(body: &[u8]) -> Vec<u8> {
    let mut frame = u32::try_from(body.len())
        .expect("a short test body")
        .to_be_bytes()
        .to_vec();
    frame.extend_from_slice(body);
    frame
}

/// Read one request frame, as a server would.
fn request(stream: &mut UnixStream) -> Vec<u8> {
    let mut header = [0u8; 4];
    stream.read_exact(&mut header).expect("request length");
    let mut body = vec![0u8; u32::from_be_bytes(header) as usize];
    stream.read_exact(&mut body).expect("request body");
    body
}

fn timing(deadline: Option<Duration>) -> Timing {
    Timing {
        operation: Duration::from_secs(10),
        deadline: deadline.map(|after| Instant::now() + after),
        response_cap: 1024,
    }
}

#[test]
fn a_request_is_framed_and_the_response_returned() {
    for deadline in [None, Some(Duration::from_secs(10))] {
        let (listener, socket, _dir) = listener();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let body = request(&mut stream);
            stream.write_all(&frame(b"pong")).expect("respond");
            body
        });

        let response = exchange(&socket, b"ping", timing(deadline)).expect("exchange");

        assert_eq!(response, b"pong");
        assert_eq!(server.join().expect("server"), b"ping");
    }
}

/// A server with no room answers before it reads, and closes. The client's
/// send may fail on the closed connection; the answer is still returned.
#[test]
fn an_answer_sent_before_the_request_was_read_is_still_returned() {
    for deadline in [None, Some(Duration::from_secs(10))] {
        let (listener, socket, _dir) = listener();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream.write_all(&frame(b"busy")).expect("respond");
        });

        // Larger than a socket buffer, so the send cannot complete.
        let response = exchange(&socket, &vec![b'x'; 4 << 20], timing(deadline));

        assert_eq!(
            response.expect("the queued answer"),
            b"busy",
            "{deadline:?}"
        );
        server.join().expect("server");
    }
}

#[test]
fn a_response_over_the_cap_is_refused_before_its_body_is_read() {
    let (listener, socket, _dir) = listener();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        request(&mut stream);
        stream
            .write_all(&2000u32.to_be_bytes())
            .expect("declare a long response");
        // Hold the connection until the client has given up.
        let _ = stream.read(&mut [0u8; 1]);
    });

    let error = exchange(&socket, b"ping", timing(None)).expect_err("a response over the cap");

    assert!(
        matches!(error, ExchangeError::ResponseTooLarge { declared: 2000 }),
        "{error:?}"
    );
    server.join().expect("server");
}

#[test]
fn a_server_that_closes_without_answering_is_a_read_failure() {
    let (listener, socket, _dir) = listener();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        request(&mut stream);
    });

    let error = exchange(&socket, b"ping", timing(None)).expect_err("no response");

    assert!(
        matches!(&error, ExchangeError::Read(read) if read.kind() == ErrorKind::UnexpectedEof),
        "{error:?}"
    );
    server.join().expect("server");
}

#[test]
fn a_socket_nobody_serves_is_a_connect_failure() {
    let (listener, socket, _dir) = listener();
    drop(listener);

    for deadline in [None, Some(Duration::from_secs(10))] {
        let error = exchange(&socket, b"ping", timing(deadline)).expect_err("nobody listens");

        assert!(matches!(error, ExchangeError::Connect(_)), "{error:?}");
    }
}

#[test]
fn a_deadline_already_passed_sends_nothing() {
    let (listener, socket, _dir) = listener();
    let past = Timing {
        deadline: Some(Instant::now()),
        ..timing(None)
    };

    let error = exchange(&socket, b"ping", past).expect_err("a spent deadline");

    assert!(
        matches!(&error, ExchangeError::Connect(connect) if connect.kind() == ErrorKind::TimedOut)
            || matches!(error, ExchangeError::DeadlineSpent),
        "{error:?}"
    );
    listener.set_nonblocking(true).expect("non-blocking");
    if let Ok((mut stream, _)) = listener.accept() {
        stream.set_nonblocking(false).expect("blocking");
        let mut sent = Vec::new();
        stream.read_to_end(&mut sent).expect("read what was sent");
        assert_eq!(sent, b"", "nothing is sent after the deadline");
    }
}

/// A response that keeps making progress still ends at the deadline. The
/// server writes its frame a byte at a time; every byte lands well inside
/// one operation timeout, so only a bound on the whole exchange refuses it.
#[test]
fn a_response_still_arriving_at_the_deadline_is_refused() {
    let (listener, socket, _dir) = listener();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        request(&mut stream);
        let frame = frame(RESPONSE);
        let mut sent = 0;
        for byte in &frame {
            if stream.write_all(&[*byte]).is_err() {
                break;
            }
            sent += 1;
            thread::sleep(Duration::from_millis(20));
        }
        let _ = stream.read(&mut [0u8; 1]);
        (sent, frame.len())
    });
    let started = Instant::now();

    let result = exchange(&socket, b"ping", timing(Some(Duration::from_millis(300))));

    let elapsed = started.elapsed();
    let Err(ExchangeError::Read(error)) = result else {
        panic!("a response past the deadline is a read failure: {result:?}");
    };
    assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    assert!(elapsed < Duration::from_millis(900), "{elapsed:?}");
    let (sent, total) = server.join().expect("server");
    assert!(sent < total, "the caller gave up before the frame finished");
}

/// Linux answers a connect to a full listener queue with `EAGAIN` and
/// nothing to poll, so the client retries until its deadline.
#[cfg(target_os = "linux")]
#[test]
fn a_full_listener_queue_expires_the_connect_deadline() {
    use std::os::fd::AsRawFd as _;
    use std::sync::mpsc;

    // An escape for the fixture itself (STD-03 R22): the call under test
    // must return on its own deadline. A connect that blocks trips this
    // one and fails the test instead of hanging it.
    const FIXTURE_DEADLINE: Duration = Duration::from_secs(10);

    let (listener, socket, _dir) = listener();
    // SAFETY: the listener owns a live listening socket; a backlog of zero
    // admits one pending peer on Linux.
    assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
    let queued = UnixStream::connect(&socket).expect("fill the queue");
    let (done, outcome) = mpsc::channel();
    let worker = thread::spawn(move || {
        let started = Instant::now();
        let result = exchange(&socket, b"ping", timing(Some(Duration::from_millis(250))));
        let _ = done.send((result, started.elapsed()));
    });

    let (result, elapsed) = match outcome.recv_timeout(FIXTURE_DEADLINE) {
        Ok(outcome) => outcome,
        Err(_) => {
            // Closing the listener wakes a blocked connect with a refusal.
            drop(listener);
            drop(queued);
            panic!("the connect outlived its deadline: it is blocking");
        }
    };
    worker.join().expect("exchange thread");

    let Err(ExchangeError::Connect(error)) = result else {
        panic!("a connect past the deadline is a connect failure: {result:?}");
    };
    assert_eq!(error.kind(), ErrorKind::TimedOut, "{error}");
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

/// A server that reads nothing and closes while the request is being sent.
#[cfg(target_os = "macos")]
fn closes_mid_request() -> (PathBuf, tempfile::TempDir, thread::JoinHandle<()>) {
    let (listener, socket, dir) = listener();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        thread::sleep(Duration::from_millis(200));
        drop(stream);
    });
    (socket, dir, server)
}

/// Darwin refuses a timeout on a socket whose peer has closed. That is the
/// peer closing, not a bad argument. The close races the client's own setup,
/// so it is tried many times.
#[test]
fn a_peer_that_closes_at_once_is_never_an_invalid_argument() {
    const TRIES: usize = 2000;
    let (listener, socket, _dir) = listener();
    let server = thread::spawn(move || {
        for _ in 0..TRIES {
            drop(listener.accept().expect("accept"));
        }
    });

    for attempt in 0..TRIES {
        let error = exchange(&socket, b"ping", timing(Some(Duration::from_secs(10))))
            .expect_err("nothing answers");
        let invalid = |source: &std::io::Error| source.kind() == ErrorKind::InvalidInput;
        let bad = match &error {
            ExchangeError::Send { send, read } => invalid(send) || invalid(read),
            ExchangeError::Connect(source) | ExchangeError::Read(source) => invalid(source),
            ExchangeError::ServerIdentity(_)
            | ExchangeError::DeadlineSpent
            | ExchangeError::ResponseTooLarge { .. } => false,
        };
        assert!(!bad, "attempt {attempt}: {error:?}");
    }
    server.join().expect("server");
}

/// On macOS a host that leaves `SIGPIPE` at its default is not killed by a
/// peer that closes. The exchange runs in a second copy of this test binary,
/// so the signal's disposition is changed for no other test.
#[cfg(target_os = "macos")]
#[test]
#[expect(
    unsafe_code,
    reason = "signal fixture: restores the default disposition the test harness ignores"
)]
#[expect(
    clippy::disallowed_methods,
    reason = "signal fixture: tells the second copy of the binary which part it plays"
)]
fn a_peer_that_closes_does_not_signal_the_caller() {
    const CHILD: &str = "CW_SANDBOX_TEST_SIGPIPE";
    const NAME: &str = "a_peer_that_closes_does_not_signal_the_caller";

    if std::env::var_os(CHILD).is_some() {
        // SAFETY: the default disposition installs no handler.
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
        for deadline in [None, Some(Duration::from_secs(10))] {
            let (socket, _dir, server) = closes_mid_request();
            exchange(&socket, &vec![b'x'; 4 << 20], timing(deadline)).expect_err("no answer");
            server.join().expect("server");
        }
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().expect("this test binary"))
        .args(["--exact", NAME])
        .env(CHILD, "1")
        .stdout(std::process::Stdio::null())
        .status()
        .expect("run the child");

    assert!(status.success(), "{status:?}");
}
