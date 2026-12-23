//! The client where `SIGPIPE` is at its default, in a binary of its own.
//!
//! The test here starts a child process. A child started while another test
//! has a listener open can hold a copy of it for a moment, and a test that
//! expects nobody to be listening then finds somebody. So this binary holds
//! no other test.

#![cfg(target_os = "macos")]
#![expect(
    clippy::expect_used,
    reason = "fixture setup: a failure in a helper is a broken fixture, not the case under test"
)]

use cw_sandbox::broker::{Timing, exchange};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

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

fn timing(deadline: Option<Duration>) -> Timing {
    let timing = Timing::new(Duration::from_secs(10), 1024);
    match deadline {
        Some(after) => timing.deadline(Instant::now() + after),
        None => timing,
    }
}

/// A server that reads nothing and closes while the request is being sent.
fn closes_mid_request() -> (PathBuf, tempfile::TempDir, thread::JoinHandle<()>) {
    let (listener, socket, dir) = listener();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        thread::sleep(Duration::from_millis(200));
        drop(stream);
    });
    (socket, dir, server)
}

/// On macOS a host that leaves `SIGPIPE` at its default is not killed by a
/// peer that closes. The exchange runs in a second copy of this test binary,
/// so the signal's disposition is changed for no other test.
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
