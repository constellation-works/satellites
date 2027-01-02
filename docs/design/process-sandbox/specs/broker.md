# cw-sandbox — Broker contract

What `cw_sandbox::broker` promises once stage 2 lands, and what it leaves to the caller. It is Orbit's plugin broker with Orbit's request schema taken out. Read at orbit `77e31a430b`, and ported at `6a10b9f0fb`, between which these files did not change; file names below are under `crates/orbit-runtime/src/host/plugin/broker/`.

## 1. What it is for

A confined child sometimes needs something only the host may do: a call that needs a credential the sandbox hides, or a write outside the sandbox's roots. The broker lets the host offer such calls on a Unix socket without trusting anything the child says about itself. The child's environment, its arguments and the request body are claims ([STD-05](../../../standards/STD-05-security-boundaries/STD-05.md) §R1). The broker's answer to who is calling comes from the kernel.

## 2. The boundary

| The crate owns | The caller owns |
| --- | --- |
| the run directory, the socket and its cleanup | the parent directory the run directory is created under |
| the frame: a four-byte big-endian length, then the body | the body's format, its schema version and its meaning, including the answer to a body it cannot parse |
| the request size cap, the timeouts and the concurrency bounds | the handler that performs a request |
| peer authentication against the anchor | what an authenticated peer may ask for |
| which connections are closed without an answer, and which two are answered with a refusal | the bytes of those two refusals, and whether a closed connection is logged |
| the client transport: connect, one exchange, the server-identity check, and where an exchange failed | parsing the response, deciding from it which side's audit owns a failure, and the variable that carries the socket path to the child |

The crate reads no body and writes none. Orbit's wire format therefore does not change: Orbit's handler still receives the JSON it defined and still renders `plugin_broker_invalid_request` for a body it cannot parse (`server.rs:377–384`), and it renders `plugin_broker_busy` and `plugin_broker_request_too_large` from the two refusals the crate reports.

## 3. What happens to a connection

In the order the server applies them (`server.rs:256–384`). The port keeps the order and the outcome of every step.

| Step | On failure | The peer sees |
| --- | --- | --- |
| Set the blocking mode and the read and write timeouts on the accepted socket | closed, not reported to the handler | nothing |
| Wait for the anchor, up to the anchor wait | closed, reported to the caller | nothing |
| Authenticate the peer against the anchor | closed, reported to the caller | nothing |
| Admit, if fewer than in-flight plus queued are admitted | answered | the caller's bytes for `Refusal::Busy` |
| Queue the admitted connection, if the queue takes it | closed, not reported to the handler | nothing |
| Take the queued connection, unless the server has stopped | closed, not reported to the handler | nothing |
| Read one frame, against a deadline that starts when a worker takes the connection | over the cap: answered. Incomplete or late: closed | the caller's bytes for `Refusal::TooLarge`, or nothing |
| Authenticate the peer again | closed, reported to the caller | nothing |
| Start the cancellation watcher (pipe and thread) | closed, reported to `Handler::watcher_failed` | nothing |
| Hand the body to the handler | the handler's own bytes | whatever the handler returns |
| Write the response and shut down the write side | ignored | a partial frame or nothing |

Two things follow and are part of the contract:

- **A peer that fails authentication learns nothing.** It is never answered, so the socket gives an unconfined or foreign process no oracle (`server.rs:264–279`, `:373–376`).
- **Three closes are reported to no handler method.** The three rows marked "not reported to the handler" are closed with no report, so `Handler::closed` does not hear them (§9). The peer sees the same close as for any other.
- **A full broker answers before it reads.** `Busy` is written without reading the request, so a client may see its own send fail and must still read the response (`client.rs:226–242`).

## 4. Surface

As stage 2 built it. Every item's contract is in its doc comment.

```rust
/// A private directory holding one run's socket. Dropping it removes what it created.
pub struct RunSocket { /* … */ }
impl RunSocket {
    /// Sweep `parent`, then create `<parent>/<random>/` at mode 0700 and reserve the socket path in it.
    pub fn create(parent: &Path) -> Result<Self, Error>;
    pub fn dir(&self) -> &Path;
    pub fn path(&self) -> &Path;
    /// What the sweep made by `create` did.
    pub fn swept(&self) -> &Sweep;
    /// Remove run directories under `parent` whose recorded owner is confirmed gone.
    pub fn sweep_orphaned(parent: &Path) -> Sweep;
    /// As a drop, and report a directory that had to stay.
    pub fn remove(self) -> Result<(), Error>;
}

/// What a sweep removed, and what it left with no running owner confirmed.
#[non_exhaustive]
pub struct Sweep { pub removed: Vec<PathBuf>, pub kept: Vec<(PathBuf, Kept)> }
pub enum Kept { NoOwnerRecord, BadOwnerRecord, OwnerUnknown { pid: u32 }, NotOurs, Failed { kind: io::ErrorKind } }

/// What a peer must be inside: on Linux the pid namespace led by a descendant of
/// `sandbox_pid`, on macOS the `sandbox-exec` process `sandbox_pid` itself.
pub struct Anchor(/* … */);
impl Anchor {
    pub fn for_sandbox(sandbox_pid: u32) -> Result<Self, Error>;
    #[cfg(feature = "test-support")]
    pub fn for_ancestor(pid: u32) -> Result<Self, Error>;
}

/// One authenticated request. `cancelled` turns true when the peer closes,
/// sends more input, or the server is shutting down. `Debug` output gives the
/// body's length and none of its bytes.
#[non_exhaustive]
pub struct Request { pub body: Vec<u8>, pub peer_pid: u32, pub cancelled: Arc<AtomicBool> }

/// The caller's side of the server.
pub trait Handler: Send + Sync {
    /// Perform one authenticated request.
    fn call(&self, request: Request) -> Vec<u8>;
    /// The body sent back for one of the two refusals that are answered.
    fn refusal(&self, refusal: Refusal) -> Vec<u8>;
    /// A connection closed without an answer, except a cancellation watcher that could not start (`watcher_failed`) and the three §3 closes marked as not reported to the handler. For the caller's log; nothing is sent.
    fn closed(&self, closed: Closed) {}
    /// A connection closed without an answer because its cancellation watcher pipe or thread could not start. For the caller's log; nothing is sent and `call` is not run.
    fn watcher_failed(&self, pid: u32, error: io::Error) {}
    /// The server could not take a waiting connection. For the caller's log, once per run of failures.
    fn accept_failed(&self, error: io::Error) {}
}

/// Answered: the peer is authenticated and gets the caller's bytes.
pub enum Refusal { Busy { in_flight: usize, queued: usize }, TooLarge { declared: u32, cap: u32 } }

/// Not answered.
pub enum Closed { NoAnchor, Unauthenticated { pid: Option<u32>, reason: String }, IncompleteRequest { pid: u32 }, PeerChanged { pid: u32, reason: String }, HandlerPanicked { pid: u32 } }

/// Owns its run socket. Dropping it stops the listener and removes what the run created.
pub struct Server { /* … */ }
impl Server {
    pub fn bind(socket: RunSocket, handler: Arc<dyn Handler>, limits: Limits) -> Result<Self, Error>;
    /// Name the sandbox peers must be inside. Connections wait for this, up to `limits.anchor_wait`.
    pub fn anchor(&self, anchor: Anchor);
    /// Admit nobody from now on: the sandbox could not be identified.
    pub fn refuse_all(&self);
    pub fn socket(&self) -> &Path;
    #[cfg(feature = "test-support")]
    pub fn wait_idle(&self, timeout: Duration) -> bool;
    pub fn shutdown(self) -> Result<(), Error>;
}

/// Built from `Limits::default()`, its fields then set one by one.
#[non_exhaustive]
pub struct Limits { pub request_cap: u32, pub operation: Duration, pub request: Duration, pub anchor_wait: Duration, pub in_flight: usize, pub queued: usize }

/// One request from inside the sandbox.
pub fn exchange(socket: &Path, body: &[u8], timing: Timing) -> Result<Response, ExchangeError>;

/// `request_sent` is true when the whole request was written. A server with no
/// room answers before it reads, so an answer can follow a request that was cut
/// short. `Debug` output gives the body's length and none of its bytes.
#[non_exhaustive]
pub struct Response { pub body: Vec<u8>, pub request_sent: bool }

#[non_exhaustive]
pub struct Timing {
    /// The timeout on each socket read and write.
    pub operation: Duration,
    /// When set, a bound on the whole exchange, connect to last response byte.
    pub deadline: Option<Instant>,
    /// When set, a bound on the connect alone, from the start of `exchange`.
    pub connect: Option<Duration>,
    /// The largest response the client will read.
    pub response_cap: u32,
}
impl Timing {
    /// No deadline and no connect limit until the two methods set them.
    pub const fn new(operation: Duration, response_cap: u32) -> Self;
    pub const fn deadline(self, deadline: Instant) -> Self;
    pub const fn connect(self, limit: Duration) -> Self;
}

/// Where an exchange failed. It does not say whether the server dispatched the request.
pub enum ExchangeError { Connect(io::Error), ServerIdentity(io::Error), DeadlineSpent, Send { send: io::Error, read: io::Error }, Read(io::Error), ResponseTooLarge { declared: u32, request_sent: bool } }
impl ExchangeError {
    /// Whether the whole request was written before the exchange failed.
    pub const fn request_sent(&self) -> bool;
    /// Whether a limit of `Timing` ended the exchange.
    pub fn timed_out(&self) -> bool;
}
```

`Limits` carries Orbit's values as defaults: a 4 MiB request cap (`protocol.rs:17`), 10 s for each socket operation and for reading a request (`server.rs:33`, `:117–123`), 10 s for the anchor (`:38`), 4 calls in flight and 16 queued (`:26–29`). `Server::bind` takes the caller's `Limits`, so a caller may set a different request cap or timeouts. `in_flight` must be from 1 through `Limits::MAX_IN_FLIGHT` and `queued` at most `Limits::MAX_QUEUED`; anything outside that is `Error::Limits` before the socket is bound, because the admission channel and the worker list are allocated up front. A zero `operation` timeout is `Error::Limits` too. `Timing` has no default: the caller gives `Timing::new` the `operation` timeout and the `response_cap` and adds a `deadline` or a `connect` limit if it wants one, so the client response cap is whatever the caller chose — Orbit's client chose 4 MiB (`client.rs:20`). The port differs from what this section first proposed in six places:

- **The server owns its run socket.** `Server::bind` takes the `RunSocket`, as Orbit's broker owns its directory, so one drop stops the listener and removes the directory, and no order between two drops can leave a socket behind.
- **`Anchor` is opaque.** The platform determines the check that `for_sandbox` uses.
- **Tests can anchor to their own process.** The off-by-default `test-support` feature adds `for_ancestor` and `Server::wait_idle`. On Linux and macOS `for_ancestor` records the process start key and accepts that process or a peer whose checked parent chain reaches it. An unavailable key or unsupported platform gives `Error::Anchor`. User checks, Linux peer pinning and reauthentication still apply. Ancestry is weaker than Linux pid namespace confinement. `Server::wait_idle` waits with a deadline until no connection holds an admitted place (after normal worker handling drops the stream, peer and anchor; it does not wait for a refused `Busy` write on the accept thread). Use the feature only in dev-dependencies and check the production graph for accidental feature unification.
- **`Server::refuse_all`.** Orbit closes its anchor slot when the sandbox cannot be identified, so peers waiting for an anchor are closed at once and not after the anchor wait. The caller needs the same act. It does not reach back: a connection admitted under an anchor set earlier keeps that anchor and is served if it still passes the second check.
- **A sweep and a removal report.** `sweep_orphaned` returns a `Sweep`, and `RunSocket::remove` and `Server::shutdown` return a `Result`, because the crate logs nothing and section 8 gives each of them something to leave in place.
- **`Closed::HandlerPanicked`.** See section 8.

Five shapes were fixed before the port because they are behaviour:

- **Two outcomes, not one.** `Refusal` is answered and `Closed` is not. Merging them would either answer an unauthenticated peer or silence a busy one.
- **Two timings, not one.** Orbit's ordinary call uses a per-operation timeout of 310 s with no total bound; only a call that carries its own deadline bounds the whole exchange, with a connect that retries until that deadline (`client.rs:165–205`, `:333–336`). A single mandatory total deadline would change the ordinary call.
- **The connect has a limit of its own.** A call that may run for minutes should still find out soon that nobody takes it. `Timing::connect` counts from the start of `exchange`, and the connect ends at it or at the deadline, whichever is first. With neither set a connect can wait for as long as the server's queue is full. Only Linux waits there: macOS refuses such a connect at once.
- **The crate reports what the client could read, not who owns the failure.** Orbit sends a failure to the caller's audit whenever the client has no usable answer (a failed connect, identity check, send or read, an oversized or unparseable response, a missing field) and whenever the answer carries one of the listener's own codes. Only a well-formed error from a dispatched call goes to the broker's audit (`client.rs:226–276`, `:314–325`). A send that succeeded does not show that the server dispatched, so the stage of a transport failure cannot decide ownership. The crate returns the response bytes or the stage that failed, and Orbit decides from the response it parses.
- **What was sent and what ran out are answers, not guesses.** Both a response and an error say whether the whole request was written, so a caller can tell an unknown outcome from a call that this crate's server cannot have dispatched. An error also says whether a time limit ended the exchange: a socket timeout has another `io::ErrorKind` than a deadline, and not the same one on every platform. A write that completes as the deadline passes counts as sent; the read after it reports the deadline. That a request was not wholly sent does not prove that another server ignored it.

## 5. Guarantees

These guarantees apply to `Anchor::for_sandbox` with or without the test feature. Each is ported from Orbit and each is a line in stage 2's security review.

1. **Only a peer inside the anchored sandbox reaches the handler.** The server checks the peer's user id against its own effective user id (`SO_PEERCRED` on Linux, `getpeereid` on macOS, `peer.rs:255`, `:291`). On Linux the peer's pid namespace must be the one led by the sandbox's namespace init, and the namespace is identified by its link, its leader's start time and the boot id, so a recycled namespace inode does not pass (`peer.rs:12`). On macOS the peer's parent chain must reach the `sandbox-exec` process the caller spawned, with start times in order, and an orphaned peer is refused.
2. **A recycled pid does not pass.** Where the kernel offers it (`SO_PEERPIDFD`, Linux 6.5 and later, `peer.rs:276`) the server holds a descriptor for the peer; otherwise it compares the peer's start time before and after. On macOS the pid comes from the peer's audit token (`LOCAL_PEERTOKEN`, `peer.rs:302`) and falls back to `LOCAL_PEERPID`.
3. **The peer is checked twice.** Once on accept and again after the request is read, immediately before the handler runs, so a peer that exits or is replaced while its request is in flight is closed without an answer.
4. **Nothing is dispatched before the frame is complete.** The length is compared with the cap — `Limits::request_cap`, 4 MiB under `Limits::default` or the caller's value — before any body is allocated. A stream that does not deliver a whole frame by the request deadline is closed. One connection carries one exchange.
5. **Waiting is bounded; the handler is not.** Every socket read and write has a timeout (a client's connect is bounded only by what its `Timing` sets), and the request must arrive within a deadline that starts when a worker takes the connection, not when it was queued. At most `Limits::in_flight` calls run and `Limits::queued` wait — four and sixteen under `Limits::default`, fewer or more under a caller-supplied `Limits` up to `Limits::MAX_IN_FLIGHT` and `Limits::MAX_QUEUED`; the next authenticated peer is answered `Busy`. The server puts no time limit on the handler: it sets `cancelled` when the peer closes, sends extra input, or the server shuts down (`server.rs:399–420`), and stopping is the handler's part.
6. **The socket is private to the user.** `RunSocket::create` first checks the parent with `cw_fs::dir::private_root` (section 8): the parent itself must be owned by the effective user, not a link, and carry no group or other permission bits (`0700` when created there; an existing parent needs only to carry none of those bits, not to be exactly `0700`); each ancestor must be owned by this user or root and, if group or others can write to it, carry the sticky bit, with an ancestor link accepted only when root owns the link and its target passes the same checks. In a shared sticky ancestor other users can still create entries and manage the entries they own; the sticky bit stops them removing or renaming an entry they do not own, so they cannot replace this user's entry for a directory on the way to the socket. The run directory is then created at `0700` in the parent, and is refused if its path does not fit `sun_path` (`socket.rs:33`, `:44–58`, `:228`). An `owner` file records the server's pid and start time when the start time can be read (`socket.rs:62–72`). The sweep leaves a directory with no owner record alone (`socket.rs:119–125`). Orbit removes any other directory whose recorded owner does not answer with the recorded start time; the port removes one only when the owner is confirmed gone (section 8).
7. **The client knows who answered.** `exchange` checks that the server's user id is its own before it sends (`client.rs:468`, `:491`), and reads no more than its response cap — the caller-supplied `Timing::response_cap` passed to `exchange`, which has no default (Orbit's client used 4 MiB, `client.rs:20`).
8. **A missing kernel facility is a refusal.** If the peer cannot be placed, because a query fails or the facility is absent, the connection is closed. It is never treated as authenticated.

## 6. What it does not promise

- **No protection from the same user outside the sandbox.** A process of the same user that is not confined can do what the handler does without asking. The broker separates a confined child from the host; it is not a boundary between two unconfined processes of one user (STD-05 §R5).
- **No secrecy of the socket path.** The path is not a credential. There is no bearer token: the random part of the directory name only avoids collisions (`socket.rs:5`).
- **No authorization.** The crate says where a peer is, not what it may do. The handler decides.
- **No server-side cap on a response.** The server writes whatever the handler returns, up to what a four-byte length can declare (`protocol.rs:97–102`, `server.rs:487–489`). Any response cap is the client's: `Timing::response_cap` is supplied by the caller to `exchange` and has no default, so `exchange` refuses a response declaring more than that (Orbit's client used 4 MiB). The server imposes none.
- **No confidentiality on the wire.** The socket is local and its directory private; the crate adds no encryption.
- **No fairness between peers inside one sandbox.** Every process in the anchored sandbox is the same peer to the broker.
- **No cleanup of a run directory without an owner record.** If the server's start time could not be read, its directory is never swept and stays until the caller removes it.
- **No cleanup a sweep is not sure of.** A directory whose owner could not be looked up, whose record is inexact, or which holds anything the crate does not create stays and is reported each time.
- **No sweep across pid namespaces.** A pid is looked up in the sweeping process's own namespace, so a broker directory shared with another pid namespace must not be swept from one that cannot see the owners.
- **No recovery from a panic that aborts.** Section 8's recovery is for a panic that unwinds, and it leaves the handler's own state to the handler.

## 7. Requirements on the host

| Platform | Needs | Without it |
| --- | --- | --- |
| Linux | `/proc` mounted | the first namespace query (`/proc/self/ns/pid`) fails at once, before any leader search starts, so no anchor is set and connections are closed when the anchor wait ends |
| Linux | the sandbox in a pid namespace of its own; the namespace leader findable through `/proc/<pid>/task/<pid>/children` (`CONFIG_PROC_CHILDREN`) | a search that starts but finds no suitable leader polls until it fails after five seconds (`process/linux.rs`, `namespace_leader`; `orbit-runtime/src/stored/recovery_authority/worker.rs:255`), so no anchor is set and connections are closed when the anchor wait ends |
| Linux | `SO_PEERPIDFD` (6.5 and later) | the start-time comparison is used instead |
| macOS | the sandbox started by a `sandbox-exec` process the caller spawned and still holds | anchoring fails |

On Linux the anchor is a pid namespace (`peer.rs:39`), so the broker pairs with a Bubblewrap sandbox. A child confined by Landlock alone shares the host's pid namespace and cannot be anchored. That is Orbit's rule today and the port keeps it.

## 8. Established in stage 2

Each test named here is in `crates/cw-sandbox/tests/`.

- **The socket file's mode.** It follows the process's umask, as in Orbit: nothing sets it. The run directory is created at `0700` and its parent carries no group or other permission bits (`0700` when created there; an existing parent needs only to carry none of those bits), so other users cannot enter either. An ancestor above the parent that group or others can write is accepted only when sticky: other users can still create entries and manage their own there, but the sticky bit stops them removing or renaming an entry they do not own, so they cannot replace this user's entry for a directory on the way to the socket (`broker.rs`, `a_bound_socket_is_reached_only_through_private_directories`).
- **A handler that panics.** In Orbit the worker thread ends and its admitted place is never released, so four panics leave a server that answers `Busy` to everyone. The port catches a panic that unwinds out of any of the handler's methods, on a worker or on the accept thread: the peer sees a close, nothing is retried, and the worker and the place stay. The place is given back by a guard, so no path through a connection keeps it. A panic in `call` or `refusal` is reported once as `Closed::HandlerPanicked`; one in `closed`, `watcher_failed` or `accept_failed` is dropped, so a report is never itself reported (`broker.rs`, `a_handler_that_panics_keeps_its_worker_and_its_place`, `a_handler_whose_callbacks_panic_keeps_the_server_serving`, `test_ancestor_watcher_failure_reports_and_keeps_serving`).
- **A cancellation watcher that cannot start.** If a worker cannot create the watcher pipe or thread, it closes the connection without calling `Handler::call` and reports the `io::Error` once to `Handler::watcher_failed(pid, error)`. A defaulted method on `Handler` was chosen over a new `Closed` variant because `Closed` is a public exhaustive enum: adding a variant would be a semver-breaking change against `0.2.1` (rejected by `cargo semver-checks`). Following the `Handler::accept_failed` precedent keeps the change semver-compatible, preserves the structured `io::Error` (`STD-02` §R10), and avoids misreporting a startup failure as `Closed::HandlerPanicked` (`broker.rs`, `test_ancestor_watcher_failure_reports_and_keeps_serving`).
- **What a sweep takes as proof.** Orbit's sweep removes a run directory whenever the recorded pid does not answer with the recorded start time, which a failed lookup of a running owner also satisfies (`socket.rs:110–148`), and it would unlink a live socket. The port asks the kernel whether the pid exists before it reads anything about it. It removes a directory only when the pid does not exist or belongs to a process with another start time, the record is a regular file of this user holding exactly a pid and a start time, and the directory holds nothing but this user's socket and owner file. Everything else is left untouched and returned in `Sweep::kept` (`broker_socket.rs`, the `a_sweep_` tests; `src/broker/tests/socket.rs` for an owner that runs and cannot be described). Orbit's sweep keeps its behaviour until its switch, which takes this one.
- **No `CONFIG_PROC_CHILDREN`.** No CI kernel lacks it, so the missing option itself is not tested. Its effect is that no namespace leader is found beneath the process, and that path is tested with a process that has none: `Anchor::for_sandbox` fails with `Error::Anchor` after five seconds (`broker.rs`, `a_process_with_no_pid_namespace_beneath_it_cannot_be_an_anchor`).
- **`cw_fs::dir::private_root` against `create_private_dir_chain`.** It checks more. Orbit creates two components under a root it has canonicalized, refuses a link at either, and sets each to `0700`. `private_root` walks every ancestor above the directory to `/`: each must be owned by this user or root and, if group or others can write to it, carry the sticky bit; an ancestor that is a link is accepted only when root owns the link, and its target is checked the same way, so a link this user owns is refused. The directory itself must be owned by the effective user, not a link, and carry no group or other permission bits: `0700` when created here (a missing ancestor is created at `0700` along the way, one component at a time), but an existing directory needs only to carry none of those bits, not to be exactly `0700`. In a shared sticky ancestor the sticky bit is the whole protection for the path: other users can still create entries and manage the entries they own, but they cannot remove or rename an entry they do not own, so they cannot replace this user's entry for a directory on the way to the socket. It refuses group or other permission bits on the directory itself where Orbit repairs it to `0700` (`broker_socket.rs`, `a_symlinked_parent_is_refused`, `a_parent_beneath_a_symlink_of_this_user_is_refused`, `a_parent_others_can_enter_is_refused`).
- **Who removes a run directory on a failure path.** The `RunSocket`, when dropped: after a failed owner write, after a failed bind, and when a server thread cannot start (`broker_socket.rs`, `dropping_a_run_socket_removes_its_directory`). It removes the owner file it wrote, the socket only once its server bound it, and the directory if that empties it. A bind that fails because the name is taken leaves what holds the name, and so the directory, in place (`broker.rs`, `a_socket_name_that_is_taken_is_reported_and_left_in_place`); Orbit unlinks it. `RunSocket::remove` and `Server::shutdown` report a directory that stayed (`broker_socket.rs`, `removing_a_run_socket_reports_a_directory_it_had_to_leave`; `broker.rs`, `shutdown_reports_a_run_directory_it_could_not_remove`).
- **An accept that fails.** Orbit's accept thread waits for the listener again after any error (`server.rs`). On Linux a process with no descriptor left leaves the connection in the queue, so the listener stays readable and the wait returns at once. The port pauses 50 ms after each further failure, which a shutdown ends at once, and serves the connection when it can. macOS closes such a connection. `Handler::accept_failed` hears of the first failure of a run and not of the rest (`broker_accept.rs`, `a_server_out_of_descriptors_reports_it_once_and_goes_on`).
- **What `refuse_all` closes.** Connections waiting for an anchor and every later one. Work admitted earlier is served (`broker.rs`, `a_server_told_to_refuse_all_still_serves_what_it_had_admitted`).

One difference between the platforms was found and is in the README: a live peer that closes its connection before a worker reads its whole request is closed unserved on macOS, where the kernel refuses a read timeout on such a socket, and dispatched on Linux (`broker.rs`, `a_peer_that_closes_before_its_request_is_read_is_served_only_on_linux`). Orbit behaves the same way.

## 9. Readers and size

- **The owner file.** One line, a pid and a start time, under each run directory. Read by the sweep and by nobody else. At most one per live run; removed with the run.
- **The sweep report.** Returned to whoever swept, and kept by the `RunSocket` a `create` made. One entry per run directory removed or left in doubt, so it is bounded by the directories under the parent. The crate keeps none of it after that value is dropped.
- **Closed connections, refusals, failed accepts and failed watchers.** The crate logs nothing. It reports each to `Handler::closed`, `Handler::refusal` or `Handler::watcher_failed`, except the three closes §3 marks as not reported to the handler, which it reports to no method. A run of failed accepts is reported once to `Handler::accept_failed`. The caller decides whether to record any of it. Orbit keeps its present warning for a refused connection and its present audit rows.
