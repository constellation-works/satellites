//! The client's side against servers that misbehave: what `exchange`
//! reports, and that its limits hold.

#![cfg(unix)]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]

use cw_sandbox::broker::{ExchangeError, Timing, exchange};
use std::io::{ErrorKind, Read as _, Write as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::mpsc;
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
    let timing = Timing::new(Duration::from_secs(10), 1024);
    match deadline {
        Some(after) => timing.deadline(Instant::now() + after),
        None => timing,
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

        assert_eq!(response.body, b"pong");
        assert!(response.request_sent);
        assert_eq!(
            format!("{response:?}"),
            "Response { body_len: 4, request_sent: true, .. }",
            "none of the body's bytes"
        );
        assert_eq!(server.join().expect("server"), b"ping");
    }
}

/// A server with no room answers before it reads, and closes. The client's
/// send fails on the closed connection; the answer is still returned, and
/// says that the request was cut short.
#[test]
fn an_answer_sent_before_the_request_was_read_is_still_returned() {
    for deadline in [None, Some(Duration::from_secs(10))] {
        let (listener, socket, _dir) = listener();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            stream.write_all(&frame(b"busy")).expect("respond");
        });

        // Larger than a socket buffer, so the send cannot complete.
        let response =
            exchange(&socket, &vec![b'x'; 4 << 20], timing(deadline)).expect("the queued answer");

        assert_eq!(response.body, b"busy", "{deadline:?}");
        assert!(!response.request_sent, "{deadline:?}");
        server.join().expect("server");
    }
}

/// The answer over the cap comes after the request was read, or in place of
/// reading it. The error says which of the two the caller has to expect.
#[test]
fn a_response_over_the_cap_is_refused_before_its_body_is_read() {
    for reads in [true, false] {
        let (listener, socket, _dir) = listener();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            if reads {
                request(&mut stream);
            }
            stream
                .write_all(&2000u32.to_be_bytes())
                .expect("declare a long response");
            if reads {
                // Hold the connection until the client has given up.
                let _ = stream.read(&mut [0u8; 1]);
            }
        });
        // A request the server does not read is larger than a socket
        // buffer, so its send cannot complete.
        let body = vec![b'x'; if reads { 4 } else { 4 << 20 }];

        let error = exchange(&socket, &body, timing(None)).expect_err("a response over the cap");

        assert!(
            matches!(error, ExchangeError::ResponseTooLarge { declared: 2000, request_sent }
                if request_sent == reads),
            "{error:?}"
        );
        assert_eq!(error.request_sent(), reads);
        assert!(!error.timed_out());
        server.join().expect("server");
    }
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
    assert!(error.request_sent() && !error.timed_out(), "{error:?}");
    server.join().expect("server");
}

#[test]
fn a_socket_nobody_serves_is_a_connect_failure() {
    let (listener, socket, _dir) = listener();
    drop(listener);

    for deadline in [None, Some(Duration::from_secs(10))] {
        let error = exchange(&socket, b"ping", timing(deadline)).expect_err("nobody listens");

        assert!(matches!(error, ExchangeError::Connect(_)), "{error:?}");
        assert!(!error.request_sent() && !error.timed_out(), "{error:?}");
    }
}

/// The limit that is used up is the one the error names, whichever it is.
#[test]
fn a_limit_already_used_up_sends_nothing() {
    const LONG: Duration = Duration::from_secs(60);
    for (used_up, says) in [
        (timing(None).deadline(Instant::now()), "deadline"),
        (timing(None).connect(Duration::ZERO), "connect limit"),
        (timing(Some(LONG)).connect(Duration::ZERO), "connect limit"),
    ] {
        let (listener, socket, _dir) = listener();

        let error = exchange(&socket, b"ping", used_up).expect_err("a limit used up");

        assert!(
            matches!(&error, ExchangeError::Connect(connect)
                if connect.kind() == ErrorKind::TimedOut && connect.to_string().contains(says)),
            "{says}: {error:?}"
        );
        assert!(error.timed_out() && !error.request_sent(), "{error:?}");
        listener.set_nonblocking(true).expect("non-blocking");
        let nobody = listener.accept().expect_err("nobody connected");
        assert_eq!(nobody.kind(), ErrorKind::WouldBlock, "{says}: {nobody}");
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
    let error = result.expect_err("a response past the deadline");
    assert!(
        matches!(&error, ExchangeError::Read(read) if read.kind() == ErrorKind::TimedOut),
        "{error:?}"
    );
    assert!(error.timed_out() && error.request_sent(), "{error:?}");
    assert!(elapsed < Duration::from_millis(900), "{elapsed:?}");
    let (sent, total) = server.join().expect("server");
    assert!(sent < total, "the caller gave up before the frame finished");
}

/// The timeout of one read or write ends an exchange that has no deadline.
/// The kernel reports it as another kind than a deadline, so the caller asks
/// the error and not the kind.
#[test]
fn an_operation_timeout_is_a_time_limit_too() {
    for answers in ["nothing", "nothing, and reads nothing"] {
        let reads = answers == "nothing";
        let (listener, socket, _dir) = listener();
        let (gone, wait) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            if reads {
                request(&mut stream);
            }
            // Hold the connection until the client has given up.
            let _ = wait.recv();
        });
        let body = vec![b'x'; if reads { 4 } else { 4 << 20 }];

        let error = exchange(
            &socket,
            &body,
            Timing::new(Duration::from_millis(100), 1024),
        )
        .expect_err("a server that does not answer");

        assert!(error.timed_out(), "{answers}: {error:?}");
        assert_eq!(error.request_sent(), reads, "{answers}: {error:?}");
        drop(gone);
        server.join().expect("server");
    }
}

/// What each failure tells its caller, for the ones no server here causes and
/// for a send and a read that fail in different ways.
#[test]
fn each_failure_says_whether_the_request_was_sent_and_a_limit_ended_it() {
    let failed = |kind: ErrorKind| std::io::Error::from(kind);
    let send = |send, read| ExchangeError::Send {
        send: failed(send),
        read: failed(read),
    };
    let cases = [
        (ExchangeError::DeadlineSpent, false, true),
        (
            ExchangeError::ServerIdentity(failed(ErrorKind::PermissionDenied)),
            false,
            false,
        ),
        (
            ExchangeError::Connect(failed(ErrorKind::NotFound)),
            false,
            false,
        ),
        (
            send(ErrorKind::BrokenPipe, ErrorKind::UnexpectedEof),
            false,
            false,
        ),
        (
            send(ErrorKind::BrokenPipe, ErrorKind::TimedOut),
            false,
            true,
        ),
        (
            send(ErrorKind::WouldBlock, ErrorKind::UnexpectedEof),
            false,
            true,
        ),
    ];
    for (error, sent, limit) in cases {
        assert_eq!(error.request_sent(), sent, "{error:?}");
        assert_eq!(error.timed_out(), limit, "{error:?}");
    }
}

/// The connect limit ends with the connect: an answer may take longer.
#[test]
fn the_connect_limit_does_not_bound_the_answer() {
    const LIMIT: Duration = Duration::from_millis(100);
    let (listener, socket, _dir) = listener();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        request(&mut stream);
        thread::sleep(LIMIT * 3);
        stream.write_all(&frame(b"pong")).expect("respond");
    });

    let response = exchange(&socket, b"ping", timing(None).connect(LIMIT)).expect("exchange");

    assert_eq!(response.body, b"pong");
    server.join().expect("server");
}

/// One exchange with a server whose queue stays full, and how long it took.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn with_a_full_queue(
    deadline: Option<Duration>,
    connect: Option<Duration>,
) -> (ExchangeError, Duration) {
    use std::os::fd::AsRawFd as _;

    // An escape for the fixture itself (STD-03 R22): the call under test
    // must return on its own limit. A connect that blocks trips this one
    // and fails the test instead of hanging it.
    const FIXTURE_DEADLINE: Duration = Duration::from_secs(10);
    // The smallest queue each kernel makes: one connection fills it.
    const BACKLOG: libc::c_int = if cfg!(target_os = "linux") { 0 } else { 1 };

    let (listener, socket, _dir) = listener();
    // SAFETY: the listener owns a live listening socket.
    assert_eq!(
        unsafe { libc::listen(listener.as_raw_fd(), BACKLOG) },
        0,
        "shorten the queue"
    );
    let queued = UnixStream::connect(&socket).expect("fill the queue");
    let (done, outcome) = mpsc::channel();
    let worker = thread::spawn(move || {
        let started = Instant::now();
        let mut timing = timing(deadline);
        timing.connect = connect;
        let result = exchange(&socket, b"ping", timing);
        let _ = done.send((result, started.elapsed()));
    });

    let Ok((result, elapsed)) = outcome.recv_timeout(FIXTURE_DEADLINE) else {
        // Closing the listener wakes a blocked connect with a refusal.
        drop(listener);
        drop(queued);
        panic!("the connect outlived its limit: it is blocking");
    };
    worker.join().expect("exchange thread");
    (result.expect_err("nobody takes the connection"), elapsed)
}

/// Linux answers a connect to a full queue with `EAGAIN` and nothing to
/// poll, so the client retries: until its connect limit or its deadline,
/// whichever is first.
#[cfg(target_os = "linux")]
#[test]
fn a_connect_to_a_full_queue_ends_at_the_first_of_its_limits() {
    const SHORT: Duration = Duration::from_millis(250);
    const LONG: Duration = Duration::from_secs(60);
    for (deadline, connect, says) in [
        (Some(SHORT), None, "deadline"),
        (None, Some(SHORT), "connect limit"),
        (Some(LONG), Some(SHORT), "connect limit"),
        (Some(SHORT), Some(LONG), "deadline"),
    ] {
        let (error, elapsed) = with_a_full_queue(deadline, connect);

        assert!(
            matches!(&error, ExchangeError::Connect(connect)
                if connect.kind() == ErrorKind::TimedOut && connect.to_string().contains(says)),
            "{says}: {error:?}"
        );
        assert!(error.timed_out() && !error.request_sent(), "{error:?}");
        assert!(elapsed >= Duration::from_millis(200), "{says}: {elapsed:?}");
        assert!(elapsed < Duration::from_secs(5), "{says}: {elapsed:?}");
    }
}

/// macOS refuses a connect to a full queue at once, as if nobody listened,
/// so it never waits for a limit and none ended it.
#[cfg(target_os = "macos")]
#[test]
fn a_connect_to_a_full_queue_is_refused_before_any_limit() {
    const LONG: Duration = Duration::from_secs(60);
    for (deadline, connect) in [
        (None, Some(LONG)),
        (Some(LONG), Some(LONG)),
        (Some(LONG), None),
    ] {
        let (error, elapsed) = with_a_full_queue(deadline, connect);

        assert!(
            matches!(&error, ExchangeError::Connect(connect)
                if connect.kind() == ErrorKind::ConnectionRefused),
            "{error:?}"
        );
        assert!(!error.timed_out() && !error.request_sent(), "{error:?}");
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    }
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
