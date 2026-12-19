//! The bounded listener.
//!
//! One accept thread authenticates each connection, then admits it to a
//! fixed pool of workers. At most [`Limits::in_flight`] requests run and
//! [`Limits::queued`] more wait; a connection beyond that is answered with
//! the caller's bytes for [`Refusal::Busy`]. A peer that is not accepted is
//! closed with no reply, so nothing reveals whether the socket belongs to a
//! live run.

use std::io::{self, Read, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use super::frame::{FrameError, read_frame, write_frame};
use super::peer::{Anchor, Peer, Rejection, authenticate, reauthenticate};
use super::socket::RunSocket;
use crate::error::{Error, Result};

/// How often a waiting read or watcher looks at the stop flag.
const POLL: Duration = Duration::from_millis(50);

/// A connection that was closed without an answer. For the caller's log:
/// the peer is told nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    /// No anchor was set before the anchor wait ended, or the server was
    /// told to refuse every peer.
    NoAnchor,
    /// The peer is not inside the anchored sandbox, or could not be placed.
    Unauthenticated {
        /// The peer's pid, when the kernel reported one.
        pid: Option<u32>,
        /// What the check found.
        reason: String,
    },
    /// The peer sent no complete request before the request deadline, or
    /// closed first. On macOS this is also what a peer that closed before a
    /// worker read its request is reported as, even if the request was
    /// whole: the kernel refuses the read's timeout on such a socket.
    IncompleteRequest {
        /// The peer's pid.
        pid: u32,
    },
    /// The peer was accepted, and by the time its request had been read it
    /// had exited, been replaced or left the sandbox.
    PeerChanged {
        /// The pid the peer had when it was accepted.
        pid: u32,
        /// What the second check found.
        reason: String,
    },
    /// The handler panicked. The worker survives and its place is released.
    HandlerPanicked {
        /// The peer's pid.
        pid: u32,
    },
}

/// A connection that is answered without reaching [`Handler::call`]. The
/// peer is authenticated and gets the caller's bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// As many connections are admitted as the server runs and queues. The
    /// request was not read.
    Busy {
        /// The calls the server runs at once.
        in_flight: usize,
        /// The calls it holds while all workers are busy.
        queued: usize,
    },
    /// The request frame declared a body over the cap. No body byte was
    /// read.
    TooLarge {
        /// The length the frame declared.
        declared: u32,
        /// The largest body the server reads.
        cap: u32,
    },
}

/// The caller's side of the server.
///
/// The crate reads no body and writes none: what a request means, what an
/// unparseable one is answered with and whether a closed connection is
/// logged are the handler's.
pub trait Handler: Send + Sync {
    /// Perform one authenticated request and return the response body.
    ///
    /// `peer_pid` is the pid the kernel reported for the caller, checked a
    /// second time just before this call. `cancelled` turns true when the
    /// peer closes its end or sends more input, or when the server is
    /// shutting down. The server puts no time limit on this call: stopping
    /// is the handler's part.
    fn call(&self, body: Vec<u8>, peer_pid: u32, cancelled: Arc<AtomicBool>) -> Vec<u8>;

    /// The body sent back for one of the two refusals that are answered.
    fn refusal(&self, refusal: Refusal) -> Vec<u8>;

    /// A connection was closed without an answer. Nothing is sent; this is
    /// for the caller's log, and the default ignores it.
    fn closed(&self, closed: Closed) {
        let _ = closed;
    }
}

/// The server's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The largest request body the server reads. A frame that declares
    /// more is answered with [`Refusal::TooLarge`].
    pub request_cap: u32,
    /// The timeout on each socket write, and on a read before a worker takes
    /// the connection.
    pub operation: Duration,
    /// How long a peer has to deliver its whole request, counted from the
    /// moment a worker takes the connection, not from when it was queued.
    pub request: Duration,
    /// How long a connection that arrives before [`Server::anchor`] waits
    /// for it.
    pub anchor_wait: Duration,
    /// The calls that run at once: the number of worker threads.
    pub in_flight: usize,
    /// The connections held while every worker is busy.
    pub queued: usize,
}

impl Default for Limits {
    /// 4 MiB, ten seconds for each of the three waits, four calls in flight
    /// and sixteen queued.
    fn default() -> Self {
        Self {
            request_cap: 4 * 1024 * 1024,
            operation: Duration::from_secs(10),
            request: Duration::from_secs(10),
            anchor_wait: Duration::from_secs(10),
            in_flight: 4,
            queued: 16,
        }
    }
}

/// One run's listening server.
///
/// It owns the run's socket directory. Dropping it, or calling
/// [`Self::shutdown`], stops accepting, sets every running call's
/// `cancelled`, joins the workers and removes the socket and its directory.
/// It waits for running handlers to return.
pub struct Server {
    // Declared in drop order: the threads are joined in `Drop` first, and
    // the socket directory goes last.
    stop: Arc<AtomicBool>,
    wake: UnixStream,
    accept: Option<JoinHandle<()>>,
    workers: Vec<JoinHandle<()>>,
    anchor: Arc<AnchorSlot>,
    socket: RunSocket,
}

impl Server {
    /// Bind `socket` and start listening, answering requests through
    /// `handler`. Every connection is closed until [`Self::anchor`] names
    /// the sandbox.
    ///
    /// The socket file's own mode is whatever the process's umask gives it:
    /// the run directory, at `0700`, is what keeps other users out. On
    /// failure the run directory is removed.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the socket cannot be bound, and [`Error::Kernel`]
    /// when the listener cannot be set up or a thread cannot be started.
    pub fn bind(socket: RunSocket, handler: Arc<dyn Handler>, limits: Limits) -> Result<Self> {
        let listener = UnixListener::bind(socket.path())
            .map_err(|error| Error::io("bind broker socket", socket.path(), error))?;
        let kernel = |source| Error::Kernel {
            action: "start the broker listener",
            source,
        };
        listener.set_nonblocking(true).map_err(kernel)?;
        let (wake, wakeup) = UnixStream::pair().map_err(kernel)?;
        let stop = Arc::new(AtomicBool::new(false));
        let admitted = Arc::new(AtomicUsize::new(0));
        let anchor = Arc::new(AnchorSlot::default());
        let (queue, pending) = mpsc::sync_channel::<Admitted>(limits.in_flight + limits.queued);
        let pending = Arc::new(Mutex::new(pending));

        // A failure below returns before `Self` exists. The queue's sender
        // is dropped with it, which ends every worker already started, and
        // `socket` is dropped, which removes the run directory.
        let mut workers = Vec::with_capacity(limits.in_flight);
        for _ in 0..limits.in_flight {
            let worker = Worker {
                limits,
                pending: Arc::clone(&pending),
                admitted: Arc::clone(&admitted),
                stop: Arc::clone(&stop),
                handler: Arc::clone(&handler),
            };
            workers.push(
                thread::Builder::new()
                    .name("cw-sandbox-broker-worker".to_owned())
                    .spawn(move || worker.run())
                    .map_err(kernel)?,
            );
        }
        let acceptor = Acceptor {
            limits,
            listener,
            wakeup,
            anchor: Arc::clone(&anchor),
            queue,
            admitted,
            stop: Arc::clone(&stop),
            handler,
        };
        let accept = thread::Builder::new()
            .name("cw-sandbox-broker".to_owned())
            .spawn(move || acceptor.run())
            .map_err(kernel)?;
        Ok(Self {
            stop,
            wake,
            accept: Some(accept),
            workers,
            anchor,
            socket,
        })
    }

    /// Accept peers that are inside `anchor` from now on. Connections that
    /// arrived earlier have waited for this, up to [`Limits::anchor_wait`].
    /// It has no effect after [`Self::refuse_all`].
    pub fn anchor(&self, anchor: Anchor) {
        self.anchor.bind(anchor);
    }

    /// Close every connection from now on, waiting ones included, without
    /// an answer. For a caller whose sandbox could not be identified: the
    /// server keeps its socket until it is dropped, and admits nobody.
    pub fn refuse_all(&self) {
        self.anchor.close();
    }

    /// The path of the socket a client connects to.
    #[must_use]
    pub fn socket(&self) -> &Path {
        self.socket.path()
    }

    /// Stop the server and remove its socket and directory. The same as
    /// dropping it.
    pub fn shutdown(self) {
        drop(self);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.anchor.close();
        self.stop.store(true, Ordering::SeqCst);
        let _ = (&self.wake).write_all(&[1]);
        if let Some(accept) = self.accept.take() {
            let _ = accept.join();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }
}

impl std::fmt::Debug for Server {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Server")
            .field("socket", &self.socket)
            .finish_non_exhaustive()
    }
}

/// The sandbox peers are checked against, set once after the sandbox is
/// spawned.
#[derive(Debug, Default)]
struct AnchorSlot {
    state: Mutex<AnchorState>,
    changed: Condvar,
}

impl AnchorSlot {
    fn bind(&self, anchor: Anchor) {
        self.set(AnchorState::Bound(Arc::new(anchor)));
    }

    fn close(&self) {
        self.set(AnchorState::Closed);
    }

    fn set(&self, next: AnchorState) {
        if let Ok(mut state) = self.state.lock() {
            if matches!(*state, AnchorState::Closed) {
                return;
            }
            *state = next;
        }
        self.changed.notify_all();
    }

    fn wait(&self, timeout: Duration) -> Option<Arc<Anchor>> {
        let deadline = Instant::now() + timeout;
        let mut state = self.state.lock().ok()?;
        loop {
            match &*state {
                AnchorState::Bound(anchor) => return Some(Arc::clone(anchor)),
                AnchorState::Closed => return None,
                AnchorState::Pending => {}
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return None;
            }
            state = self.changed.wait_timeout(state, remaining).ok()?.0;
        }
    }
}

#[derive(Debug, Default)]
enum AnchorState {
    #[default]
    Pending,
    Bound(Arc<Anchor>),
    /// The sandbox could not be identified, or the server is shutting down.
    Closed,
}

/// An authenticated connection waiting for a worker.
struct Admitted {
    stream: UnixStream,
    peer: Peer,
    anchor: Arc<Anchor>,
}

struct Acceptor {
    limits: Limits,
    listener: UnixListener,
    wakeup: UnixStream,
    anchor: Arc<AnchorSlot>,
    queue: SyncSender<Admitted>,
    admitted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handler: Arc<dyn Handler>,
}

impl Acceptor {
    /// Block until a connection is pending or shutdown was requested.
    fn wait_readable(&self) -> bool {
        let mut fds = [
            libc::pollfd {
                fd: self.listener.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: self.wakeup.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        loop {
            // SAFETY: `fds` is a valid array of two initialized pollfds.
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
            if rc >= 0 {
                return fds[1].revents == 0 && !self.stop.load(Ordering::SeqCst);
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return false;
            }
        }
    }

    fn admit(&self, stream: UnixStream) {
        // An accepted socket may inherit the listener's non-blocking flag.
        if stream.set_nonblocking(false).is_err()
            || stream
                .set_read_timeout(Some(self.limits.operation))
                .is_err()
            || stream
                .set_write_timeout(Some(self.limits.operation))
                .is_err()
        {
            return;
        }
        let Some(anchor) = self.anchor.wait(self.limits.anchor_wait) else {
            self.handler.closed(Closed::NoAnchor);
            return;
        };
        let peer = match authenticate(&stream, &anchor) {
            Ok(peer) => peer,
            Err(Rejection { pid, reason }) => {
                self.handler.closed(Closed::Unauthenticated { pid, reason });
                return;
            }
        };
        let bound = self.limits.in_flight + self.limits.queued;
        if self.admitted.fetch_add(1, Ordering::SeqCst) >= bound {
            self.admitted.fetch_sub(1, Ordering::SeqCst);
            respond(
                stream,
                &self.handler.refusal(Refusal::Busy {
                    in_flight: self.limits.in_flight,
                    queued: self.limits.queued,
                }),
            );
            return;
        }
        let admitted = Admitted {
            stream,
            peer,
            anchor,
        };
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) =
            self.queue.try_send(admitted)
        {
            self.admitted.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn run(self) {
        while !self.stop.load(Ordering::SeqCst) {
            if !self.wait_readable() {
                break;
            }
            while !self.stop.load(Ordering::SeqCst) {
                match self.listener.accept() {
                    Ok((stream, _)) => self.admit(stream),
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    // Nothing is pending, or the accept failed: wait for the
                    // listener to be readable again.
                    Err(_) => break,
                }
            }
        }
    }
}

struct Worker {
    limits: Limits,
    pending: Arc<Mutex<Receiver<Admitted>>>,
    admitted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handler: Arc<dyn Handler>,
}

impl Worker {
    fn serve(&self, admitted: Admitted) {
        let Admitted {
            mut stream,
            peer,
            anchor,
        } = admitted;
        let mut reader = RequestReader {
            stream: &mut stream,
            stop: &self.stop,
            deadline: Instant::now() + self.limits.request,
        };
        let body = match read_frame(&mut reader, self.limits.request_cap) {
            Ok(body) => body,
            Err(FrameError::TooLarge { declared }) => {
                respond(
                    stream,
                    &self.handler.refusal(Refusal::TooLarge {
                        declared,
                        cap: self.limits.request_cap,
                    }),
                );
                return;
            }
            Err(FrameError::Io(_)) => {
                self.handler
                    .closed(Closed::IncompleteRequest { pid: peer.pid });
                return;
            }
        };
        if let Err(Rejection { reason, .. }) = reauthenticate(&peer, &anchor) {
            self.handler.closed(Closed::PeerChanged {
                pid: peer.pid,
                reason,
            });
            return;
        }
        let response = self.call(&stream, body, peer.pid);
        respond(stream, &response);
    }

    fn call(&self, stream: &UnixStream, body: Vec<u8>, peer_pid: u32) -> Vec<u8> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let finished = AtomicBool::new(false);
        thread::scope(|scope| {
            // One request per connection. End of input, a socket error or
            // extra input ends that call. No signal is sent from here: what
            // the handler started is the handler's to stop.
            scope.spawn(|| {
                let mut fd = libc::pollfd {
                    fd: stream.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let wait = libc::c_int::try_from(POLL.as_millis()).unwrap_or(libc::c_int::MAX);
                while !finished.load(Ordering::SeqCst) {
                    // SAFETY: `fd` is initialized and the stream stays open
                    // for this scope.
                    let ready = unsafe { libc::poll(&raw mut fd, 1, wait) };
                    if self.stop.load(Ordering::SeqCst) || ready > 0 {
                        cancelled.store(true, Ordering::SeqCst);
                        break;
                    }
                    if ready < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted
                    {
                        cancelled.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            });
            let _finish = Finish(&finished);
            self.handler.call(body, peer_pid, Arc::clone(&cancelled))
        })
    }

    fn run(self) {
        loop {
            let next = match self.pending.lock() {
                Ok(pending) => pending.recv(),
                Err(_) => return,
            };
            let Ok(admitted) = next else {
                return;
            };
            if !self.stop.load(Ordering::SeqCst) {
                let pid = admitted.peer.pid;
                // A handler that panics must not take the worker or its
                // admitted place with it: four panics would leave a server
                // that answers `Busy` for ever. The connection is dropped,
                // so the peer sees a close.
                if catch_unwind(AssertUnwindSafe(|| self.serve(admitted))).is_err() {
                    self.handler.closed(Closed::HandlerPanicked { pid });
                }
            }
            self.admitted.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

/// Ends the watcher when the handler returns or unwinds.
struct Finish<'a>(&'a AtomicBool);

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Bounds every socket read of a request, including reads that keep making
/// progress: one deadline covers the length and the body.
struct RequestReader<'a> {
    stream: &'a mut UnixStream,
    stop: &'a AtomicBool,
    deadline: Instant,
}

impl RequestReader<'_> {
    fn remaining(&self) -> io::Result<Duration> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "broker stopped",
            ));
        }
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "request deadline elapsed",
            ));
        }
        Ok(remaining)
    }
}

impl Read for RequestReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let remaining = self.remaining()?;
            // Short waits bound shutdown latency even when no bytes arrive.
            self.stream.set_read_timeout(Some(remaining.min(POLL)))?;
            match self.stream.read(buf) {
                Ok(count) => {
                    self.remaining()?;
                    return Ok(count);
                }
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) => {}
                Err(error) => return Err(error),
            }
        }
    }
}

fn respond(mut stream: UnixStream, body: &[u8]) {
    let _ = write_frame(&mut stream, body);
    let _ = stream.shutdown(std::net::Shutdown::Write);
}
