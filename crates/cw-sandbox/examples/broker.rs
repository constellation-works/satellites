//! Serve one call to a child inside a sandbox, over a broker socket.
//!
//! Usage: `broker <directory>`. The directory must be missing or a private
//! directory of this user, and short: the socket's path has to fit a socket
//! address. The host creates a run socket under it and starts this program
//! again inside a sandbox, `sandbox-exec` on macOS and a pid namespace made
//! by `unshare` on Linux. The child sends one request and prints the answer.

#[cfg(any(target_os = "linux", target_os = "macos"))]
use cw_sandbox::broker::{
    Anchor, Closed, Handler, Limits, Refusal, Request, RunSocket, Server, Timing, exchange,
};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::path::Path;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::process::Command;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::sync::Arc;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::{Duration, Instant};

/// The host's side of the calls: here, one that upper-cases its request.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Shout;

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Handler for Shout {
    // What a request means is the handler's. The crate has only said who
    // sent it: a process inside the sandbox this host started.
    fn call(&self, request: Request) -> Vec<u8> {
        let text = String::from_utf8_lossy(&request.body).to_uppercase();
        format!("{text} (asked by pid {})", request.peer_pid).into_bytes()
    }

    // The two refusals the server answers. Their wording is the handler's.
    fn refusal(&self, refusal: Refusal) -> Vec<u8> {
        match refusal {
            Refusal::Busy { .. } => b"busy, try again".to_vec(),
            Refusal::TooLarge { declared, cap } => {
                format!("a request of {declared} bytes is over the cap of {cap}").into_bytes()
            }
        }
    }

    // A connection closed without an answer. The crate logs nothing.
    #[expect(
        clippy::print_stderr,
        reason = "the example reports a closed connection where a host would log it"
    )]
    fn closed(&self, closed: Closed) {
        eprintln!("closed without an answer: {closed:?}");
    }

    #[expect(
        clippy::print_stderr,
        reason = "the example reports a closed connection where a host would log it"
    )]
    fn watcher_failed(&self, pid: u32, error: std::io::Error) {
        eprintln!("closed without an answer for pid {pid}: watcher failed: {error}");
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(
    clippy::disallowed_methods,
    reason = "the example's composition root reads its arguments and starts the sandbox"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<_> = std::env::args_os().skip(1).collect();
    match arguments.as_slice() {
        [call, socket] if call == "call" => child(Path::new(socket)),
        [parent] => host(Path::new(parent)),
        _ => Err("usage: broker <directory>".into()),
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
#[expect(
    clippy::print_stderr,
    reason = "the example says why it does nothing here"
)]
fn main() {
    eprintln!("the broker authenticates peers only on Linux and macOS");
}

/// The child's side, inside the sandbox: one request, one response.
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(clippy::print_stdout, reason = "the example prints the answer it got")]
fn child(socket: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let timing = Timing::new(Duration::from_secs(10), 64 * 1024)
        .deadline(Instant::now() + Duration::from_secs(30))
        .connect(Duration::from_secs(5));
    let response = exchange(socket, b"hello from the sandbox", timing)?;
    println!("{}", String::from_utf8_lossy(&response.body));
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[expect(
    clippy::disallowed_methods,
    reason = "the example's composition root starts the sandbox and waits for it"
)]
fn host(parent: &Path) -> Result<(), Box<dyn std::error::Error>> {
    // 1. A private directory for this run and the server on its socket.
    //    Until an anchor is set, nobody is served.
    let socket = RunSocket::create(parent)?;
    let server = Server::bind(socket, Arc::new(Shout), Limits::default())?;

    // 2. Start the sandbox. How the socket's path reaches the child is the
    //    caller's: here, an argument. The path is not a credential.
    let mut child = sandbox(&std::env::current_exe()?)
        .arg("call")
        .arg(server.socket())
        .spawn()?;

    // 3. Name the sandbox. If it cannot be identified, admit nobody: the
    //    child's request is then closed without an answer.
    match Anchor::for_sandbox(child.id()) {
        Ok(anchor) => server.anchor(anchor),
        Err(_) => server.refuse_all(),
    }
    let status = child.wait()?;

    // 4. Stop serving. This removes the socket and the run directory, and
    //    says so if it could not.
    server.shutdown()?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("the sandboxed child ended with {status}").into())
    }
}

/// A Seatbelt profile that allows everything: the broker's anchor on macOS
/// is the sandbox process, whatever its profile denies.
#[cfg(target_os = "macos")]
fn sandbox(program: &Path) -> Command {
    let mut command = Command::new("/usr/bin/sandbox-exec");
    command
        .args(["-p", "(version 1)(allow default)"])
        .arg(program);
    command
}

/// A pid namespace with `program` as its leader, in a user namespace that
/// maps this user to itself, so the peer keeps the server's user id.
#[cfg(target_os = "linux")]
fn sandbox(program: &Path) -> Command {
    let mut command = Command::new("/usr/bin/unshare");
    command
        .args(["--user", "--map-current-user", "--pid", "--fork"])
        .arg(program);
    command
}
