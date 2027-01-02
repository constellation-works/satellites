//! The bounded listener.
//!
//! One accept thread authenticates each connection, then admits it to a
//! fixed pool of workers. At most [`Limits::in_flight`] requests run and
//! [`Limits::queued`] more wait; a connection beyond that is answered with
//! the caller's bytes for [`Refusal::Busy`]. A peer that is not accepted is
//! closed with no reply, so nothing reveals whether the socket belongs to a
//! live run. An accept that fails is tried again and reported, and does not
//! stop the server.

use std::fmt;
use std::io::{self, Read, Write as _};
use std::os::fd::AsRawFd as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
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
///
/// A connection closed because its cancellation watcher could not be started
/// is reported to [`Handler::watcher_failed`] instead, keeping this
/// exhaustive enum semver-compatible. A few closes have no variant at all;
/// [`Handler::closed`] names them.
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
    /// [`Handler::call`] or [`Handler::refusal`] panicked for this peer.
    /// The server goes on serving.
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
///
/// A panic that unwinds out of any of these methods does not stop the
/// server. In [`Self::call`], [`Self::refusal`], [`Self::closed`] or
/// [`Self::watcher_failed`] it stays in the connection it happened on: that
/// connection is closed without an answer, the worker and its place go on to
/// the next one, and nothing is retried. A panic in [`Self::call`] or
/// [`Self::refusal`] is reported once, as [`Closed::HandlerPanicked`]; a
/// panic in [`Self::closed`], [`Self::watcher_failed`] or
/// [`Self::accept_failed`] is dropped, and what it was reporting with it.
/// The handler's own state after its panic, a poisoned lock for one, is the
/// handler's to recover. A process built to abort on panic ends as it would
/// anywhere else.
pub trait Handler: Send + Sync {
    /// Perform one authenticated request and return the response body.
    ///
    /// The server puts no time limit on this call: stopping when
    /// [`Request::cancelled`] turns true is the handler's part.
    fn call(&self, request: Request) -> Vec<u8>;

    /// The body sent back for one of the two refusals that are answered.
    ///
    /// The [`Refusal::Busy`] body is written by the accept thread itself,
    /// before it takes another connection. Keep it small, a few hundred
    /// bytes: one that does not fit the socket's send buffer, sent to a peer
    /// that does not read, holds up accepting until [`Limits::operation`]
    /// ends the write.
    fn refusal(&self, refusal: Refusal) -> Vec<u8>;

    /// A connection was closed without an answer. Nothing is sent; this is
    /// for the caller's log, and the default ignores it.
    ///
    /// Not every close without an answer comes here. A connection closed
    /// because its cancellation watcher could not be started is reported to
    /// [`Self::watcher_failed`]. Three closes are reported to neither method:
    /// a connection whose blocking mode or read or write timeout could not be
    /// set on its socket, a connection that could not be queued for a worker,
    /// and a queued connection still waiting when the server stops. Each peer
    /// sees a close, as it does for the reported ones.
    fn closed(&self, closed: Closed) {
        let _ = closed;
    }

    /// A connection was closed without an answer because its cancellation
    /// watcher pipe or thread could not be started, for instance because
    /// this process is out of descriptors or threads. Nothing is sent, and
    /// [`Self::call`] is not run. This is for the caller's log, and the
    /// default ignores it.
    ///
    /// Called once for each connection that fails at watcher startup. A
    /// panic here is dropped and is not reported as
    /// [`Closed::HandlerPanicked`]. The server keeps its worker and goes on
    /// serving.
    fn watcher_failed(&self, pid: u32, error: io::Error) {
        let _ = (pid, error);
    }

    /// The server could not take a waiting connection, for instance because
    /// this process is out of descriptors. This is for the caller's log, and
    /// the default ignores it.
    ///
    /// The server goes on trying, with a short pause after each further
    /// failure. Linux leaves the connection waiting, so it is served once
    /// the cause has passed; macOS closes it. Failures in a row are reported
    /// once, with the error of the first: a failure is reported again only
    /// after a connection was taken or none was left waiting.
    fn accept_failed(&self, error: io::Error) {
        let _ = error;
    }
}

/// One authenticated request, as [`Handler::call`] takes it.
///
/// Its `Debug` output gives the body's length and none of its bytes: they are
/// whatever the peer sent.
#[non_exhaustive]
#[derive(Clone)]
pub struct Request {
    /// The request's bytes, as the peer framed them.
    pub body: Vec<u8>,
    /// The pid the kernel reported for the caller, checked a second time
    /// just before the call.
    pub peer_pid: u32,
    /// Turns true when the peer closes its end or sends more input, or when
    /// the server is shutting down.
    pub cancelled: Arc<AtomicBool>,
}

impl fmt::Debug for Request {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Request")
            .field("body_len", &self.body.len())
            .field("peer_pid", &self.peer_pid)
            .field("cancelled", &self.cancelled.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

/// The server's bounds. Start from [`Limits::default`] and set the ones that
/// differ:
///
/// ```
/// use cw_sandbox::broker::Limits;
///
/// let mut limits = Limits::default();
/// limits.in_flight = 1;
/// limits.queued = 4;
/// ```
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The largest request body the server reads. A frame that declares
    /// more is answered with [`Refusal::TooLarge`].
    pub request_cap: u32,
    /// The timeout on each socket write, and on a read before a worker takes
    /// the connection. Must be nonzero.
    pub operation: Duration,
    /// How long a peer has to deliver its whole request, counted from the
    /// moment a worker takes the connection, not from when it was queued.
    /// Any duration is accepted: [`Duration::MAX`] in effect sets no limit.
    pub request: Duration,
    /// How long a connection that arrives before [`Server::anchor`] waits
    /// for it. Any duration is accepted: [`Duration::MAX`] in effect sets no
    /// limit. Connections are taken one at a time, so later ones wait too.
    pub anchor_wait: Duration,
    /// The calls that run at once: the number of worker threads. Must be from
    /// 1 through [`Self::MAX_IN_FLIGHT`].
    pub in_flight: usize,
    /// The connections held while every worker is busy. Must be at most
    /// [`Self::MAX_QUEUED`]. The admission channel allocates one slot for
    /// each running and waiting connection before the socket is bound.
    pub queued: usize,
}

impl Limits {
    /// Most worker threads [`Server::bind`] will start.
    ///
    /// [`Self::in_flight`] must be from 1 through this. Each call in flight
    /// is one thread, and the worker list is allocated for that many handles
    /// before the socket is bound. 256 is well above the default of four, and
    /// a larger count is [`Error::Limits`] rather than a longer list.
    pub const MAX_IN_FLIGHT: usize = 256;

    /// Most connections that may wait while every worker is busy.
    ///
    /// [`Self::queued`] must be at most this. [`Server::bind`] allocates the
    /// admission channel for `in_flight + queued` slots before it binds the
    /// socket. 16_384 waiting connections, with [`Self::MAX_IN_FLIGHT`]
    /// workers, stays inside an 8 MiB budget even if a slot is 256 bytes; the
    /// standard library's slot is a few dozen bytes. A longer queue is
    /// [`Error::Limits`] rather than a panic or an abort from that allocation.
    pub const MAX_QUEUED: usize = 16_384;

    /// Bytes assumed for one admission-channel slot when checking the caps.
    /// Larger than the slot the standard library allocates today.
    const SLOT_BUDGET: usize = 256;

    /// Most bytes the admission channel may allocate up front.
    const CHANNEL_BUDGET: usize = 8 * 1024 * 1024;

    /// Validate worker and queue capacities and return their sum.
    fn bound(self) -> Result<usize> {
        const {
            assert!(
                (Self::MAX_IN_FLIGHT + Self::MAX_QUEUED) * Self::SLOT_BUDGET
                    <= Self::CHANNEL_BUDGET
            );
        }
        if self.operation.is_zero() {
            return Err(Error::Limits {
                in_flight: self.in_flight,
                queued: self.queued,
                reason: "operation must be nonzero",
            });
        }
        if self.in_flight == 0 {
            return Err(Error::Limits {
                in_flight: self.in_flight,
                queued: self.queued,
                reason: "in_flight must be at least 1",
            });
        }
        if self.in_flight > Self::MAX_IN_FLIGHT {
            return Err(Error::Limits {
                in_flight: self.in_flight,
                queued: self.queued,
                reason: "in_flight exceeds Limits::MAX_IN_FLIGHT",
            });
        }
        if self.queued > Self::MAX_QUEUED {
            return Err(Error::Limits {
                in_flight: self.in_flight,
                queued: self.queued,
                reason: "queued exceeds Limits::MAX_QUEUED",
            });
        }
        self.in_flight
            .checked_add(self.queued)
            .ok_or(Error::Limits {
                in_flight: self.in_flight,
                queued: self.queued,
                reason: "in_flight + queued overflows usize",
            })
    }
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
/// It waits for running handlers to return. Only [`Self::shutdown`] can say
/// that the directory could not be removed.
#[cfg_attr(
    not(feature = "test-support"),
    doc = "
The default build excludes the test-only idle wait.

```compile_fail,E0599
use cw_sandbox::broker::Server;
use std::time::Duration;
fn check(server: &Server) {
    let _ = server.wait_idle(Duration::ZERO);
}
```"
)]
pub struct Server {
    stop: Arc<AtomicBool>,
    wake: UnixStream,
    accept: Option<JoinHandle<()>>,
    workers: Vec<JoinHandle<()>>,
    anchor: Arc<AnchorSlot>,
    #[cfg(feature = "test-support")]
    admitted: Arc<Admission>,
    path: PathBuf,
    // Removed after the threads are joined: by `shutdown`, or when this
    // field is dropped.
    socket: Option<RunSocket>,
}

impl Server {
    /// Bind `socket` and start listening, answering requests through
    /// `handler`. Every connection is closed until [`Self::anchor`] names
    /// the sandbox.
    ///
    /// The limits are validated, and the admission channel and the worker
    /// list allocated for them, before the socket is bound: an out-of-range
    /// limit is refused without a socket being bound.
    ///
    /// The socket file's own mode is whatever the process's umask gives it:
    /// the run directory, at `0700`, is what keeps other users out. On
    /// failure the run directory is removed, unless the socket's name was
    /// taken: whatever holds that name was not bound by this call and is
    /// left where it is, in its directory.
    ///
    /// # Errors
    ///
    /// [`Error::Limits`] when `limits.operation` is zero, `limits.in_flight` is zero or above
    /// [`Limits::MAX_IN_FLIGHT`], or when `limits.queued` is above
    /// [`Limits::MAX_QUEUED`]. [`Error::Io`] when the socket cannot be bound,
    /// and [`Error::Kernel`] when the listener cannot be set up or a thread
    /// cannot be started.
    pub fn bind(mut socket: RunSocket, handler: Arc<dyn Handler>, limits: Limits) -> Result<Self> {
        let bound = limits.bound()?;
        // Allocated before the socket is bound, as the `Limits` docs say:
        // an allocation failure here leaves no bound socket behind.
        let (queue, pending) = mpsc::sync_channel::<Admitted>(bound);
        let mut workers = Vec::with_capacity(limits.in_flight);
        let listener = UnixListener::bind(socket.path())
            .map_err(|error| Error::io("bind broker socket", socket.path(), error))?;
        socket.bound();
        let path = socket.path().to_path_buf();
        let kernel = |source| Error::Kernel {
            action: "start the broker listener",
            source,
        };
        listener.set_nonblocking(true).map_err(kernel)?;
        let (wake, wakeup) = UnixStream::pair().map_err(kernel)?;
        let stop = Arc::new(AtomicBool::new(false));
        let admitted = Arc::new(Admission::default());
        let anchor = Arc::new(AnchorSlot::default());
        let pending = Arc::new(Mutex::new(pending));

        // A failure below returns before `Self` exists. The queue's sender
        // is dropped with it, which ends every worker already started, and
        // `socket` is dropped, which removes the run directory.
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
            bound,
            listener,
            wakeup,
            anchor: Arc::clone(&anchor),
            queue,
            admitted: Arc::clone(&admitted),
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
            #[cfg(feature = "test-support")]
            admitted,
            path,
            socket: Some(socket),
        })
    }

    /// Accept peers that are inside `anchor` from now on. Connections that
    /// arrived earlier have waited for this, up to [`Limits::anchor_wait`].
    /// It has no effect after [`Self::refuse_all`]. A connection is checked
    /// both times against the anchor it was admitted under, so a second
    /// call changes nothing for one already admitted.
    pub fn anchor(&self, anchor: Anchor) {
        self.anchor.bind(anchor);
    }

    /// Admit nobody from now on. A connection that is waiting for an anchor
    /// and every connection made later are closed without an answer, as
    /// [`Closed::NoAnchor`]. This is for a caller whose sandbox could not be
    /// identified: the server keeps its socket until it is dropped.
    ///
    /// It does not reach back. A connection admitted under an anchor that
    /// was set earlier keeps that anchor: it is checked against it again
    /// before its call, and served if it still passes. To stop those too,
    /// shut the server down.
    pub fn refuse_all(&self) {
        self.anchor.close();
    }

    /// The path of the socket a client connects to.
    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.path
    }

    /// Wait up to `timeout` until no connection holds an admitted place.
    ///
    /// **Tests only.** Keep the `test-support` feature out of production
    /// builds; Cargo unifies features, so check the production dependency
    /// graph.
    ///
    /// During normal serving, a worker releases its place only after
    /// handling returns and drops the connection's stream, peer, and anchor.
    /// This does not wait for a refused [`Refusal::Busy`] connection on the
    /// accept thread, which releases its tentative count before answering and
    /// dropping the refused socket. Any duration is accepted, up to
    /// [`Duration::MAX`].
    ///
    /// Returns `true` when the count reached zero before `timeout` elapsed.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        self.admitted.wait_idle(timeout)
    }

    /// Stop accepting, cancel what runs and join every thread. A second
    /// call does nothing.
    fn halt(&mut self) {
        self.anchor.close();
        self.stop.store(true, Ordering::SeqCst);
        if let Some(accept) = self.accept.take() {
            // Written once, while the accept thread still holds the other
            // end: a write to a closed socket can raise `SIGPIPE`.
            let _ = (&self.wake).write_all(&[1]);
            let _ = accept.join();
        }
        for worker in self.workers.drain(..) {
            let _ = worker.join();
        }
    }

    /// Stop the server and remove its socket and directory. Dropping it
    /// does the same and cannot report.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the server has stopped and its run directory is
    /// still there: it holds something the server did not create, which is
    /// left in place, or a removal failed.
    pub fn shutdown(mut self) -> Result<()> {
        self.halt();
        self.socket.take().map_or(Ok(()), RunSocket::remove)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.halt();
    }
}

impl std::fmt::Debug for Server {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Server")
            .field("socket", &self.path)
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
        let started = Instant::now();
        let mut state = self.state.lock().ok()?;
        loop {
            match &*state {
                AnchorState::Bound(anchor) => return Some(Arc::clone(anchor)),
                AnchorState::Closed => return None,
                AnchorState::Pending => {}
            }
            let remaining = time_left(started, timeout);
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

/// Count of admitted connections, plus an idle notification channel when
/// `test-support` is enabled.
#[derive(Debug, Default)]
struct Admission {
    count: AtomicUsize,
    #[cfg(feature = "test-support")]
    idle: (Mutex<()>, Condvar),
}

impl Admission {
    fn acquire(&self) -> usize {
        self.count.fetch_add(1, Ordering::SeqCst)
    }

    fn release(&self) {
        let previous = self.count.fetch_sub(1, Ordering::SeqCst);
        #[cfg(feature = "test-support")]
        if previous == 1 {
            // Take and drop the mutex before notifying so a waiter that
            // observed a nonzero count cannot miss the notification.
            drop(self.idle.0.lock());
            self.idle.1.notify_all();
        }
        #[cfg(not(feature = "test-support"))]
        let _ = previous;
    }

    #[cfg(feature = "test-support")]
    fn wait_idle(&self, timeout: Duration) -> bool {
        let started = Instant::now();
        let Ok(mut guard) = self.idle.0.lock() else {
            return false;
        };
        loop {
            if self.count.load(Ordering::SeqCst) == 0 {
                return true;
            }
            let remaining = time_left(started, timeout);
            if remaining.is_zero() {
                return false;
            }
            let Ok((next, _)) = self.idle.1.wait_timeout(guard, remaining) else {
                return false;
            };
            guard = next;
        }
    }
}

/// An authenticated connection waiting for a worker.
struct Admitted {
    stream: UnixStream,
    peer: Peer,
    anchor: Arc<Anchor>,
}

struct Acceptor {
    limits: Limits,
    bound: usize,
    listener: UnixListener,
    wakeup: UnixStream,
    anchor: Arc<AnchorSlot>,
    queue: SyncSender<Admitted>,
    admitted: Arc<Admission>,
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
        // A failure here closes the connection with no report to the
        // handler: `Handler::closed` documents this.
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
            report(&*self.handler, Closed::NoAnchor);
            return;
        };
        let peer = match authenticate(&stream, &anchor) {
            Ok(peer) => peer,
            Err(Rejection { pid, reason }) => {
                report(&*self.handler, Closed::Unauthenticated { pid, reason });
                return;
            }
        };
        if self.admitted.acquire() >= self.bound {
            self.admitted.release();
            let busy = Refusal::Busy {
                in_flight: self.limits.in_flight,
                queued: self.limits.queued,
            };
            if let Some(body) = refusal_body(&*self.handler, busy, peer.pid) {
                respond(stream, &body);
            }
            return;
        }
        let admitted = Admitted {
            stream,
            peer,
            anchor,
        };
        // A connection the queue cannot take is closed with no report
        // (`Handler::closed` documents this).
        if let Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) =
            self.queue.try_send(admitted)
        {
            self.admitted.release();
        }
    }

    /// Wait for a moment, or until shutdown is requested.
    fn pause(&self) {
        let mut wakeup = libc::pollfd {
            fd: self.wakeup.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `wakeup` is a valid single-element poll array.
        let ready = unsafe { libc::poll(&raw mut wakeup, 1, poll_millis()) };
        if ready < 0 {
            thread::sleep(POLL);
        }
    }

    fn run(self) {
        // Whether the last accept failed: a run of failures is one report.
        let mut failing = false;
        while !self.stop.load(Ordering::SeqCst) {
            if !self.wait_readable() {
                break;
            }
            while !self.stop.load(Ordering::SeqCst) {
                match self.listener.accept() {
                    Ok((stream, _)) => {
                        failing = false;
                        self.admit(stream);
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                    // Nothing is pending: wait for the listener to be
                    // readable again.
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                        failing = false;
                        break;
                    }
                    // The connection can still be pending, and the listener
                    // readable: without a pause this would turn at full
                    // speed for as long as the cause lasts.
                    Err(_) if failing => {
                        self.pause();
                        break;
                    }
                    Err(error) => {
                        failing = true;
                        let _ = catch_unwind(AssertUnwindSafe(|| {
                            self.handler.accept_failed(error);
                        }));
                    }
                }
            }
        }
    }
}

struct Worker {
    limits: Limits,
    pending: Arc<Mutex<Receiver<Admitted>>>,
    admitted: Arc<Admission>,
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
            started: Instant::now(),
            limit: self.limits.request,
        };
        let body = match read_frame(&mut reader, self.limits.request_cap) {
            Ok(body) => body,
            Err(FrameError::TooLarge { declared }) => {
                let too_large = Refusal::TooLarge {
                    declared,
                    cap: self.limits.request_cap,
                };
                if let Some(body) = refusal_body(&*self.handler, too_large, peer.pid) {
                    respond(stream, &body);
                }
                return;
            }
            Err(FrameError::Io(_)) => {
                report(&*self.handler, Closed::IncompleteRequest { pid: peer.pid });
                return;
            }
        };
        if let Err(Rejection { reason, .. }) = reauthenticate(&peer, &anchor) {
            let pid = peer.pid;
            report(&*self.handler, Closed::PeerChanged { pid, reason });
            return;
        }
        // Without a cancellation watcher the handler cannot safely run.
        match self.call(&stream, body, peer.pid) {
            Ok(response) => respond(stream, &response),
            Err(error) => watcher_failed(&*self.handler, peer.pid, error),
        }
    }

    fn call(&self, stream: &UnixStream, body: Vec<u8>, peer_pid: u32) -> io::Result<Vec<u8>> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (done, finish) = io::pipe()?;
        thread::scope(|scope| {
            thread::Builder::new().spawn_scoped(scope, || {
                // One request per connection. EOF, errors and extra input
                // all cancel the call. The handler owns stopping its work.
                let mut fds = [stream.as_raw_fd(), done.as_raw_fd()].map(|fd| libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                });
                loop {
                    // SAFETY: Both poll entries are initialized and their
                    // descriptors stay open for this scope.
                    let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, poll_millis()) };
                    if ready > 0 && fds[1].revents != 0 {
                        return;
                    }
                    if self.stop.load(Ordering::SeqCst)
                        || ready > 0
                        || (ready < 0
                            && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted)
                    {
                        cancelled.store(true, Ordering::SeqCst);
                        return;
                    }
                }
            })?;
            // Write to the pipe before the scope joins, even on unwind: a
            // forked process holding a copy of the write end must not keep
            // the watcher waiting.
            let _finish = Finish { pipe: finish };
            Ok(self.handler.call(Request {
                body,
                peer_pid,
                cancelled: Arc::clone(&cancelled),
            }))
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
            // Released however this connection ends, an unwind included.
            let _place = Place(&self.admitted);
            // A connection still queued when the server stops is dropped
            // with no report (`Handler::closed` documents this).
            if !self.stop.load(Ordering::SeqCst) {
                let pid = admitted.peer.pid;
                // A handler that panics must not take the worker or its
                // admitted place with it: four panics would leave a server
                // that answers `Busy` for ever. The connection is dropped,
                // so the peer sees a close.
                if catch_unwind(AssertUnwindSafe(|| self.serve(admitted))).is_err() {
                    report(&*self.handler, Closed::HandlerPanicked { pid });
                }
            }
        }
    }
}

/// One admitted connection's place in the bound, given back on drop.
struct Place<'a>(&'a Admission);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// Signals the watcher when the handler returns or unwinds.
struct Finish {
    pipe: io::PipeWriter,
}

impl Drop for Finish {
    fn drop(&mut self) {
        // Written once while the watcher's read end is still open: a write
        // to a closed pipe can raise `SIGPIPE`.
        let _ = self.pipe.write_all(&[1]);
    }
}

/// Bounds every socket read of a request, including reads that keep making
/// progress: one limit, counted from `started`, covers the length and the body.
struct RequestReader<'a> {
    stream: &'a mut UnixStream,
    stop: &'a AtomicBool,
    started: Instant,
    limit: Duration,
}

impl RequestReader<'_> {
    fn remaining(&self) -> io::Result<Duration> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "broker stopped",
            ));
        }
        let remaining = time_left(self.started, self.limit);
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

/// What is left of a wait of `limit` that began at `started`. Counted from
/// the elapsed time: `started + limit` panics for a limit the clock cannot
/// represent, and the caller may set any.
fn time_left(started: Instant, limit: Duration) -> Duration {
    limit.saturating_sub(started.elapsed())
}

/// [`POLL`] as `poll` takes it.
fn poll_millis() -> libc::c_int {
    libc::c_int::try_from(POLL.as_millis()).unwrap_or(libc::c_int::MAX)
}

/// The handler's bytes for a refusal. `None` when it panicked: the peer is
/// then closed without an answer, and that is reported in the refusal's
/// place.
fn refusal_body(handler: &dyn Handler, refusal: Refusal, pid: u32) -> Option<Vec<u8>> {
    let body = catch_unwind(AssertUnwindSafe(|| handler.refusal(refusal))).ok();
    if body.is_none() {
        report(handler, Closed::HandlerPanicked { pid });
    }
    body
}

/// Tell the handler a connection was closed without an answer. A handler
/// that panics here is not told that either: nothing reports a report.
fn report(handler: &dyn Handler, closed: Closed) {
    let _ = catch_unwind(AssertUnwindSafe(|| handler.closed(closed)));
}

/// Tell the handler a connection was closed because its cancellation watcher
/// could not start. A panic here is dropped so it is never reported as
/// [`Closed::HandlerPanicked`].
fn watcher_failed(handler: &dyn Handler, pid: u32, error: io::Error) {
    let _ = catch_unwind(AssertUnwindSafe(|| handler.watcher_failed(pid, error)));
}

fn respond(mut stream: UnixStream, body: &[u8]) {
    let _ = write_frame(&mut stream, body);
    let _ = stream.shutdown(std::net::Shutdown::Write);
}
