//! The client's side: one request, one response.
//!
//! A confined process calls [`exchange`] with the socket path its host gave
//! it. The crate reports the response bytes or the step that failed, and
//! whether the whole request was sent. It does not say whether the server
//! dispatched the request: a send that succeeded does not show that, so who
//! owns a failure is decided by the caller from the response it parses.

use std::fmt;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd as _, FromRawFd as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::{Duration, Instant};

use super::frame::{FrameError, read_frame, write_frame};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::peer::effective_uid;
use super::peer::option_len;

/// The pause before a connect that found the listener's queue full is tried
/// again.
const CONNECT_RETRY: Duration = Duration::from_millis(10);

/// What a timeout error says when the exchange deadline ended the wait.
const DEADLINE_ELAPSED: &str = "broker exchange deadline elapsed";

/// What it says when the connect limit did.
const CONNECT_ELAPSED: &str = "broker connect limit elapsed";

/// Where an exchange failed. None of these says whether the server
/// dispatched the request; [`Self::request_sent`] says whether it can have.
#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    /// The socket could not be connected, or its timeouts could not be set.
    #[error("cannot connect to the broker socket")]
    Connect(#[source] io::Error),
    /// The process serving the socket is not this user's, or could not be
    /// identified. Nothing was sent.
    #[error("cannot verify who serves the broker socket")]
    ServerIdentity(#[source] io::Error),
    /// The deadline passed before the request could be sent.
    #[error("the exchange deadline passed before the request was sent")]
    DeadlineSpent,
    /// The request could not be sent, and no response could be read
    /// either. A server that is full answers before it reads, so a failed
    /// send alone is not a failure: see [`exchange`].
    #[error("cannot send the request to the broker")]
    Send {
        /// Why the send failed.
        #[source]
        send: io::Error,
        /// Why the response could not be read afterwards.
        read: io::Error,
    },
    /// The request was sent and no complete response could be read.
    #[error("cannot read the broker's response")]
    Read(#[source] io::Error),
    /// The response declared a body over the client's cap. No body byte was
    /// read.
    #[error("the broker's response declares {declared} bytes, over the client's cap")]
    ResponseTooLarge {
        /// The length the response declared.
        declared: u32,
        /// Whether the whole request was written, as in
        /// [`Response::request_sent`].
        request_sent: bool,
    },
}

impl ExchangeError {
    /// Whether the whole request was written to the socket before the
    /// exchange failed.
    ///
    /// `true` means that the server may have received the request and acted
    /// on it, so its outcome is unknown. `false` means that the frame was
    /// cut short or never begun. A [`Server`](super::Server) hands no such
    /// request to its handler. It is no proof that another server ignored
    /// what did arrive.
    #[must_use]
    pub const fn request_sent(&self) -> bool {
        match self {
            Self::Connect(_)
            | Self::ServerIdentity(_)
            | Self::DeadlineSpent
            | Self::Send { .. } => false,
            Self::Read(_) => true,
            Self::ResponseTooLarge { request_sent, .. } => *request_sent,
        }
    }

    /// Whether a time limit of [`Timing`] ended the exchange: the connect
    /// limit, the deadline, or the timeout of one read or write.
    ///
    /// Ask this and not the kind of the error inside: a socket timeout has
    /// another kind than a deadline, and not the same one on every platform.
    #[must_use]
    pub fn timed_out(&self) -> bool {
        let limit = |error: &io::Error| {
            matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            )
        };
        match self {
            Self::DeadlineSpent => true,
            Self::Connect(error) | Self::Read(error) => limit(error),
            Self::Send { send, read } => limit(send) || limit(read),
            Self::ServerIdentity(_) | Self::ResponseTooLarge { .. } => false,
        }
    }
}

/// What [`exchange`] got back.
///
/// Its `Debug` output gives the body's length and none of its bytes: they are
/// whatever the server's handler returned.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct Response {
    /// The response's bytes, as the server framed them.
    pub body: Vec<u8>,
    /// Whether the whole request was written to the socket. A server with
    /// no room answers before it reads, so an answer can follow a request
    /// that was cut short. `true` does not say that the server read it.
    pub request_sent: bool,
}

impl fmt::Debug for Response {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Response")
            .field("body_len", &self.body.len())
            .field("request_sent", &self.request_sent)
            .finish_non_exhaustive()
    }
}

/// How long an exchange may take, and how much it reads.
///
/// ```
/// use cw_sandbox::broker::Timing;
/// use std::time::{Duration, Instant};
///
/// let timing = Timing::new(Duration::from_secs(10), 64 * 1024)
///     .deadline(Instant::now() + Duration::from_secs(300))
///     .connect(Duration::from_secs(5));
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// The timeout on each socket read and write. With no `deadline` this
    /// is their only bound: a response that keeps arriving can take longer.
    pub operation: Duration,
    /// When set, a bound on the whole exchange, from the connect to the
    /// last response byte. Each read and write is given what is left of it
    /// in place of `operation`.
    pub deadline: Option<Instant>,
    /// When set, a bound on the connect alone, counted from the start of
    /// [`exchange`]. The connect ends at this or at `deadline`, whichever
    /// is first. With neither set it can wait for as long as the server's
    /// queue is full.
    pub connect: Option<Duration>,
    /// The largest response body the client reads.
    pub response_cap: u32,
}

impl Timing {
    /// A timeout for each read and write and a cap on the response, with no
    /// deadline and no connect limit.
    #[must_use]
    pub const fn new(operation: Duration, response_cap: u32) -> Self {
        Self {
            operation,
            deadline: None,
            connect: None,
            response_cap,
        }
    }

    /// When a connect that starts now has to be done.
    fn connect_bound(&self) -> Option<Bound> {
        let deadline = self.deadline.map(|ends| Bound {
            ends,
            elapsed: DEADLINE_ELAPSED,
        });
        // A limit past the end of the clock is no limit.
        let limit = self
            .connect
            .and_then(|limit| Instant::now().checked_add(limit))
            .map(|ends| Bound {
                ends,
                elapsed: CONNECT_ELAPSED,
            });
        match (deadline, limit) {
            (Some(deadline), Some(limit)) if limit.ends < deadline.ends => Some(limit),
            (Some(deadline), _) => Some(deadline),
            (None, limit) => limit,
        }
    }

    /// Bound the whole exchange: see the field [`Self::deadline`].
    #[must_use]
    pub const fn deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Bound the connect alone: see the field [`Self::connect`].
    #[must_use]
    pub const fn connect(mut self, limit: Duration) -> Self {
        self.connect = Some(limit);
        self
    }
}

/// When a wait has to end, and what to say when it did.
#[derive(Clone, Copy)]
struct Bound {
    ends: Instant,
    elapsed: &'static str,
}

impl Bound {
    /// The time left, or a timeout error once there is none.
    fn remaining(self) -> io::Result<Duration> {
        let remaining = self.ends.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, self.elapsed));
        }
        Ok(remaining)
    }
}

/// A socket whose every read and write is bounded by one exchange deadline,
/// so partial progress cannot restart the clock. Without a deadline it
/// defers to the socket timeouts set once up front.
struct ExchangeStream {
    stream: UnixStream,
    deadline: Option<Bound>,
}

impl ExchangeStream {
    /// The time left, or a timeout error once the deadline has passed.
    fn remaining(&self) -> io::Result<Option<Duration>> {
        self.deadline.map(Bound::remaining).transpose()
    }

    /// Report a socket timeout under a deadline as the deadline elapsing.
    fn failed(&self, error: io::Error) -> io::Error {
        match self.deadline {
            Some(deadline)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                io::Error::new(io::ErrorKind::TimedOut, deadline.elapsed)
            }
            _ => error,
        }
    }
}

impl Read for ExchangeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if let Some(remaining) = self.remaining()?
            && let Err(error) = self.stream.set_read_timeout(Some(remaining))
        {
            if !cfg!(target_os = "macos") || error.raw_os_error() != Some(libc::EINVAL) {
                return Err(error);
            }
            // Darwin rejects `SO_RCVTIMEO` after the peer closes, even with
            // a reply still queued. Drain only the bytes available at once,
            // so a stale socket timeout cannot extend the shared deadline.
            self.stream.set_nonblocking(true)?;
        }
        let count = self.stream.read(buf).map_err(|error| self.failed(error))?;
        // What arrived too late is not returned.
        self.remaining()?;
        Ok(count)
    }
}

impl Write for ExchangeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(remaining) = self.remaining()?
            && let Err(error) = self.stream.set_write_timeout(Some(remaining))
        {
            if !cfg!(target_os = "macos") || error.raw_os_error() != Some(libc::EINVAL) {
                return Err(error);
            }
            // The peer has closed, as for a read: let the write say so,
            // without a timeout that can no longer be set.
            self.stream.set_nonblocking(true)?;
        }
        // What was written stays written, whatever the time is now. Calling
        // it a failure would report a request the server has in full as one
        // that was cut short. The next read or write sees the deadline.
        self.stream.write(buf).map_err(|error| self.failed(error))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

/// Send `body` to the server at `socket` and return its response.
///
/// The server's user id is checked against this process's before anything
/// is sent. The response is read even when the send failed: a server with
/// no room answers before it reads the request, and the client's write may
/// see a closed pipe after that answer is already queued.
///
/// A response is whatever the server's handler returned, including its
/// bytes for a refusal. An `Err` means only that no response could be read.
///
/// A connect waits while the server's queue is full on Linux, up to
/// [`Timing::connect`] and [`Timing::deadline`]. macOS refuses such a
/// connect at once, and so does this.
///
/// # Errors
///
/// [`ExchangeError`], naming the step that failed.
pub fn exchange(socket: &Path, body: &[u8], timing: Timing) -> Result<Response, ExchangeError> {
    let stream = connect(socket, timing.connect_bound()).map_err(ExchangeError::Connect)?;
    verify_server_uid(&stream).map_err(ExchangeError::ServerIdentity)?;
    let mut stream = ExchangeStream {
        stream,
        deadline: timing.deadline.map(|ends| Bound {
            ends,
            elapsed: DEADLINE_ELAPSED,
        }),
    };
    if stream.remaining().is_err() {
        return Err(ExchangeError::DeadlineSpent);
    }
    set_operation_timeouts(&stream.stream, timing.operation).map_err(ExchangeError::Connect)?;
    let sent = write_frame(&mut stream, body);
    let request_sent = sent.is_ok();
    match read_frame(&mut stream, timing.response_cap) {
        Ok(body) => Ok(Response { body, request_sent }),
        Err(FrameError::TooLarge { declared }) => Err(ExchangeError::ResponseTooLarge {
            declared,
            request_sent,
        }),
        Err(FrameError::Io(read)) => Err(match sent {
            Ok(()) => ExchangeError::Read(read),
            Err(send) => ExchangeError::Send { send, read },
        }),
    }
}

/// Set the operation timeouts after connect. Darwin can reject a timeout
/// option with `EINVAL` when the peer closes between connect and this call.
/// Make the socket non-blocking in that case so a response already queued by
/// the peer can still be drained without an unbounded read.
fn set_operation_timeouts(stream: &UnixStream, operation: Duration) -> io::Result<()> {
    match stream
        .set_read_timeout(Some(operation))
        .and_then(|()| stream.set_write_timeout(Some(operation)))
    {
        Ok(()) => Ok(()),
        Err(error) if cfg!(target_os = "macos") && error.raw_os_error() == Some(libc::EINVAL) => {
            stream.set_nonblocking(true)
        }
        Err(error) => Err(error),
    }
}

// Linux returns `EAGAIN` when a Unix listener's queue is full, without a
// pending connection to poll. Retry with fresh non-blocking sockets until the
// bound; other platforms may report `EINPROGRESS` instead.
fn connect(path: &Path, bound: Option<Bound>) -> io::Result<UnixStream> {
    let Some(bound) = bound else {
        return UnixStream::connect(path);
    };
    let bytes = path.as_os_str().as_bytes();
    // SAFETY: all-zero is a valid `sockaddr_un`.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if bytes.contains(&0) || bytes.len() >= address.sun_path.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid broker socket path",
        ));
    }
    address.sun_family = libc::sa_family_t::try_from(libc::AF_UNIX).unwrap_or_default();
    #[cfg(target_os = "macos")]
    {
        address.sun_len = u8::try_from(size_of_val(&address)).unwrap_or(u8::MAX);
    }
    for (slot, byte) in address.sun_path.iter_mut().zip(bytes) {
        *slot = libc::c_char::from_ne_bytes([*byte]);
    }
    loop {
        bound.remaining()?;
        // Linux sets close-on-exec atomically, so the socket cannot leak
        // into a child started meanwhile.
        #[cfg(target_os = "linux")]
        let socket_type = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
        #[cfg(not(target_os = "linux"))]
        let socket_type = libc::SOCK_STREAM;
        // SAFETY: `socket` returns a new owned descriptor or -1.
        let fd = unsafe { libc::socket(libc::AF_UNIX, socket_type, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is newly owned and is transferred exactly once.
        let stream = unsafe { UnixStream::from_raw_fd(fd) };
        #[cfg(not(target_os = "linux"))]
        {
            // SAFETY: `fd` is live, and `F_SETFD` takes an integer flag.
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        // Darwin has no `MSG_NOSIGNAL` for std's writes to lean on: without
        // this option a write to a closed peer raises `SIGPIPE`.
        #[cfg(target_os = "macos")]
        {
            let on: libc::c_int = 1;
            // SAFETY: `fd` is live, and the option takes an int of the size
            // given.
            let set = unsafe {
                libc::setsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_NOSIGPIPE,
                    (&raw const on).cast(),
                    option_len::<libc::c_int>(),
                )
            };
            if set != 0 {
                return Err(io::Error::last_os_error());
            }
        }
        stream.set_nonblocking(true)?;
        // SAFETY: `address` is initialized and its full size is valid for
        // `AF_UNIX`.
        let rc = unsafe {
            libc::connect(
                fd,
                (&raw const address).cast(),
                option_len::<libc::sockaddr_un>(),
            )
        };
        if rc == 0 {
            bound.remaining()?;
            stream.set_nonblocking(false)?;
            return Ok(stream);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::EINPROGRESS) {
            return finish_connect(stream, bound);
        }
        if error.kind() != io::ErrorKind::WouldBlock && error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
        std::thread::sleep(bound.remaining()?.min(CONNECT_RETRY));
    }
}

/// Wait for a connect that is in progress to finish, until `bound`.
fn finish_connect(stream: UnixStream, bound: Bound) -> io::Result<UnixStream> {
    loop {
        let remaining = bound.remaining()?;
        let mut pollfd = libc::pollfd {
            fd: stream.as_raw_fd(),
            events: libc::POLLOUT,
            revents: 0,
        };
        let wait = libc::c_int::try_from(remaining.as_millis().saturating_add(1))
            .unwrap_or(libc::c_int::MAX);
        // SAFETY: `pollfd` is a valid single-element poll array.
        let ready = unsafe { libc::poll(&raw mut pollfd, 1, wait) };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 {
            continue;
        }
        if let Some(error) = stream.take_error()? {
            return Err(error);
        }
        bound.remaining()?;
        stream.set_nonblocking(false)?;
        return Ok(stream);
    }
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(super) fn require_same_uid(server: u32, caller: u32) -> io::Result<()> {
    if server == caller {
        Ok(())
    } else {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the server's user id differs from the caller's",
        ))
    }
}

#[cfg(target_os = "linux")]
fn verify_server_uid(stream: &UnixStream) -> io::Result<()> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut size = option_len::<libc::ucred>();
    // SAFETY: both pointers address a live `ucred` and its length for this
    // call.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &raw mut size,
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if size as usize != size_of::<libc::ucred>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid server credentials",
        ));
    }
    require_same_uid(credentials.uid, effective_uid())
}

#[cfg(target_os = "macos")]
fn verify_server_uid(stream: &UnixStream) -> io::Result<()> {
    let mut uid = 0;
    let mut gid = 0;
    // SAFETY: `getpeereid` fills the two live output integers.
    if unsafe { libc::getpeereid(stream.as_raw_fd(), &raw mut uid, &raw mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    require_same_uid(uid, effective_uid())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn verify_server_uid(_stream: &UnixStream) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "the server is identified only on Linux and macOS",
    ))
}
