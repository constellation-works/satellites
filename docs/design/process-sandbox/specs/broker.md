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
| Set the read and write timeouts on the accepted socket | closed | nothing |
| Wait for the anchor, up to the anchor wait | closed, reported to the caller | nothing |
| Authenticate the peer against the anchor | closed, reported to the caller | nothing |
| Admit, if fewer than in-flight plus queued are admitted | answered | the caller's bytes for `Refusal::Busy` |
| Read one frame, against a deadline that starts when a worker takes the connection | over the cap: answered. Incomplete or late: closed | the caller's bytes for `Refusal::TooLarge`, or nothing |
| Authenticate the peer again | closed, reported to the caller | nothing |
| Hand the body to the handler | the handler's own bytes | whatever the handler returns |
| Write the response and shut down the write side | ignored | a partial frame or nothing |

Two things follow and are part of the contract:

- **A peer that fails authentication learns nothing.** It is never answered, so the socket gives an unconfined or foreign process no oracle (`server.rs:264–279`, `:373–376`).
- **A full broker answers before it reads.** `Busy` is written without reading the request, so a client may see its own send fail and must still read the response (`client.rs:226–242`).

## 4. Surface

As stage 2 built it. Every item's contract is in its doc comment.

```rust
/// A private directory holding one run's socket. Dropping it removes the directory.
pub struct RunSocket { /* … */ }
impl RunSocket {
    /// Sweep `parent`, then create `<parent>/<random>/` at mode 0700 and reserve the socket path in it.
    pub fn create(parent: &Path) -> Result<Self, Error>;
    pub fn dir(&self) -> &Path;
    pub fn path(&self) -> &Path;
    /// Remove run directories under `parent` whose recorded owner is no longer that process.
    pub fn sweep_orphaned(parent: &Path);
}

/// What a peer must be inside: on Linux the pid namespace led by a descendant of
/// `sandbox_pid`, on macOS the `sandbox-exec` process `sandbox_pid` itself.
pub struct Anchor(/* … */);
impl Anchor {
    pub fn for_sandbox(sandbox_pid: u32) -> Result<Self, Error>;
}

/// The caller's side of the server.
pub trait Handler: Send + Sync {
    /// Perform one authenticated request. `cancelled` turns true when the peer
    /// closes, sends more input, or the server is shutting down.
    fn call(&self, body: Vec<u8>, peer_pid: u32, cancelled: Arc<AtomicBool>) -> Vec<u8>;
    /// The body sent back for one of the two refusals that are answered.
    fn refusal(&self, refusal: Refusal) -> Vec<u8>;
    /// A connection closed without an answer. For the caller's log; nothing is sent.
    fn closed(&self, closed: Closed) {}
}

/// Answered: the peer is authenticated and gets the caller's bytes.
pub enum Refusal { Busy { in_flight: usize, queued: usize }, TooLarge { declared: u32, cap: u32 } }

/// Not answered.
pub enum Closed { NoAnchor, Unauthenticated { pid: Option<u32>, reason: String }, IncompleteRequest { pid: u32 }, PeerChanged { pid: u32, reason: String }, HandlerPanicked { pid: u32 } }

/// Owns its run socket. Dropping it stops the listener and removes the directory.
pub struct Server { /* … */ }
impl Server {
    pub fn bind(socket: RunSocket, handler: Arc<dyn Handler>, limits: Limits) -> Result<Self, Error>;
    /// Name the sandbox peers must be inside. Connections wait for this, up to `limits.anchor_wait`.
    pub fn anchor(&self, anchor: Anchor);
    /// Close every connection from now on: the sandbox could not be identified.
    pub fn refuse_all(&self);
    pub fn socket(&self) -> &Path;
    pub fn shutdown(self);
}

pub struct Limits { pub request_cap: u32, pub operation: Duration, pub request: Duration, pub anchor_wait: Duration, pub in_flight: usize, pub queued: usize }

/// One request from inside the sandbox.
pub fn exchange(socket: &Path, body: &[u8], timing: Timing) -> Result<Vec<u8>, ExchangeError>;

pub struct Timing {
    /// The timeout on each socket read and write.
    pub operation: Duration,
    /// When set, a bound on the whole exchange, connect to last response byte.
    pub deadline: Option<Instant>,
    /// The largest response the client will read.
    pub response_cap: u32,
}

/// Where an exchange failed. It does not say whether the server dispatched the request.
pub enum ExchangeError { Connect(io::Error), ServerIdentity(io::Error), DeadlineSpent, Send { send: io::Error, read: io::Error }, Read(io::Error), ResponseTooLarge { declared: u32 } }
```

`Limits` carries Orbit's values as defaults: a 4 MiB request cap (`protocol.rs:17`), 10 s for each socket operation and for reading a request (`server.rs:33`, `:117–123`), 10 s for the anchor (`:38`), 4 calls in flight and 16 queued (`:26–29`). The port differs from what this section first proposed in four places:

- **The server owns its run socket.** `Server::bind` takes the `RunSocket`, as Orbit's broker owns its directory, so one drop stops the listener and removes the directory, and no order between two drops can leave a socket behind.
- **`Anchor` is opaque.** Which kind a platform has is not the caller's choice, so the two kinds are not public variants.
- **`Server::refuse_all`.** Orbit closes its anchor slot when the sandbox cannot be identified, so waiting peers are closed at once and not after the anchor wait. The caller needs the same act.
- **`Closed::HandlerPanicked`.** See section 8.

Three shapes were fixed before the port because they are behaviour:

- **Two outcomes, not one.** `Refusal` is answered and `Closed` is not. Merging them would either answer an unauthenticated peer or silence a busy one.
- **Two timings, not one.** Orbit's ordinary call uses a per-operation timeout of 310 s with no total bound; only a call that carries its own deadline bounds the whole exchange, with a connect that retries until that deadline (`client.rs:165–205`, `:333–336`). A single mandatory total deadline would change the ordinary call.
- **The crate reports what the client could read, not who owns the failure.** Orbit sends a failure to the caller's audit whenever the client has no usable answer (a failed connect, identity check, send or read, an oversized or unparseable response, a missing field) and whenever the answer carries one of the listener's own codes. Only a well-formed error from a dispatched call goes to the broker's audit (`client.rs:226–276`, `:314–325`). A send that succeeded does not show that the server dispatched, so the stage of a transport failure cannot decide ownership. The crate returns the response bytes or the stage that failed, and Orbit decides from the response it parses.

## 5. Guarantees

Each is ported from Orbit and each is a line in stage 2's security review.

1. **Only a peer inside the anchored sandbox reaches the handler.** The server checks the peer's user id against its own effective user id (`SO_PEERCRED` on Linux, `getpeereid` on macOS, `peer.rs:255`, `:291`). On Linux the peer's pid namespace must be the one led by the sandbox's namespace init, and the namespace is identified by its link, its leader's start time and the boot id, so a recycled namespace inode does not pass (`peer.rs:12`). On macOS the peer's parent chain must reach the `sandbox-exec` process the caller spawned, with start times in order, and an orphaned peer is refused.
2. **A recycled pid does not pass.** Where the kernel offers it (`SO_PEERPIDFD`, Linux 6.5 and later, `peer.rs:276`) the server holds a descriptor for the peer; otherwise it compares the peer's start time before and after. On macOS the pid comes from the peer's audit token (`LOCAL_PEERTOKEN`, `peer.rs:302`) and falls back to `LOCAL_PEERPID`.
3. **The peer is checked twice.** Once on accept and again after the request is read, immediately before the handler runs, so a peer that exits or is replaced while its request is in flight is closed without an answer.
4. **Nothing is dispatched before the frame is complete.** The length is compared with the cap before any body is allocated. A stream that does not deliver a whole frame by the request deadline is closed (STD-05 §R18). One connection carries one exchange.
5. **Waiting is bounded; the handler is not.** Every socket read and write has a timeout, and the request must arrive within a deadline that starts when a worker takes the connection, not when it was queued. At most four calls run and sixteen wait; the next authenticated peer is answered `Busy`. The server puts no time limit on the handler: it sets `cancelled` when the peer closes, sends extra input, or the server shuts down (`server.rs:399–420`), and stopping is the handler's part.
6. **The socket is private to the user.** The run directory is created at `0700` one component at a time without following a link, and is refused if its path does not fit `sun_path` (`socket.rs:33`, `:44–58`, `:228`). An `owner` file records the server's pid and start time when the start time can be read (`socket.rs:62–72`). The sweep removes only a directory whose recorded owner is no longer that process, and leaves a directory with no owner record alone (`socket.rs:119–125`).
7. **The client knows who answered.** `exchange` checks that the server's user id is its own before it sends (`client.rs:468`, `:491`), and reads no more than its response cap (`client.rs:20`).
8. **A missing kernel facility is a refusal.** If the peer cannot be placed, because a query fails or the facility is absent, the connection is closed. It is never treated as authenticated.

## 6. What it does not promise

- **No protection from the same user outside the sandbox.** A process of the same user that is not confined can do what the handler does without asking. The broker separates a confined child from the host; it is not a boundary between two unconfined processes of one user (STD-05 §R5).
- **No secrecy of the socket path.** The path is not a credential. There is no bearer token: the random part of the directory name only avoids collisions (`socket.rs:5`).
- **No authorization.** The crate says where a peer is, not what it may do. The handler decides.
- **No server-side cap on a response.** The server writes whatever the handler returns, up to what a four-byte length can declare (`protocol.rs:97–102`, `server.rs:487–489`). The 4 MiB response cap is the client's.
- **No confidentiality on the wire.** The socket is local and its directory private; the crate adds no encryption.
- **No fairness between peers inside one sandbox.** Every process in the anchored sandbox is the same peer to the broker.
- **No cleanup of a run directory without an owner record.** If the server's start time could not be read, its directory is never swept and stays until the caller removes it.

## 7. Requirements on the host

| Platform | Needs | Without it |
| --- | --- | --- |
| Linux | `/proc` mounted; the sandbox in a pid namespace of its own; the namespace leader findable through `/proc/<pid>/task/<pid>/children` (`CONFIG_PROC_CHILDREN`) | the leader lookup finds no descendant and fails after five seconds (`orbit-runtime/src/stored/recovery_authority/worker.rs:255`), so no anchor is set and connections are closed when the anchor wait ends |
| Linux | `SO_PEERPIDFD` (6.5 and later) | the start-time comparison is used instead |
| macOS | the sandbox started by a `sandbox-exec` process the caller spawned and still holds | anchoring fails |

On Linux the anchor is a pid namespace (`peer.rs:39`), so the broker pairs with a Bubblewrap sandbox. A child confined by Landlock alone shares the host's pid namespace and cannot be anchored. That is Orbit's rule today and the port keeps it.

## 8. Established in stage 2

Each test named here is in `crates/cw-sandbox/tests/`.

- **The socket file's mode.** It follows the process's umask, as in Orbit: nothing sets it. The run directory and its parent, both `0700`, keep other users out (`broker.rs`, `a_bound_socket_is_reached_only_through_private_directories`).
- **A handler that panics.** In Orbit the worker thread ends and its admitted place is never released, so four panics leave a server that answers `Busy` to everyone. The port catches the panic: the peer sees a close, the worker and the place stay, and `Closed::HandlerPanicked` is reported (`broker.rs`, `a_handler_that_panics_keeps_its_worker_and_its_place`). This is the one behaviour the port changes.
- **No `CONFIG_PROC_CHILDREN`.** No CI kernel lacks it, so the missing option itself is not tested. Its effect is that no namespace leader is found beneath the process, and that path is tested with a process that has none: `Anchor::for_sandbox` fails with `Error::Anchor` after five seconds (`broker.rs`, `a_process_with_no_pid_namespace_beneath_it_cannot_be_an_anchor`).
- **`cw_fs::dir::private_root` against `create_private_dir_chain`.** It checks more. Orbit creates two components under a root it has canonicalized, refuses a link at either, and sets each to `0700`. `private_root` walks every ancestor to `/`: each must be owned by this user or root, not writable by group or others unless sticky, and not a link this user owns; the directory itself must be this user's, not a link, and already `0700` if it exists. It refuses a wrong mode where Orbit repairs it (`broker_socket.rs`, `a_symlinked_parent_is_refused`, `a_parent_beneath_a_symlink_of_this_user_is_refused`, `a_parent_others_can_enter_is_refused`).
- **Who removes a run directory on a failure path.** The `RunSocket`, when dropped: after a failed owner write, after a failed bind, and when a server thread cannot start (`broker.rs`, `a_socket_that_cannot_be_bound_leaves_no_run_directory`; `broker_socket.rs`, `dropping_a_run_socket_removes_its_directory`). A directory that holds a name the crate did not create is left in place.

One difference between the platforms was found and is in the README: a live peer that closes its connection before a worker reads its whole request is closed unserved on macOS, where the kernel refuses a read timeout on such a socket, and dispatched on Linux (`broker.rs`, `a_peer_that_closes_before_its_request_is_read_is_served_only_on_linux`). Orbit behaves the same way.

## 9. Readers and size

- **The owner file.** One line, a pid and a start time, under each run directory. Read by the sweep and by nobody else. At most one per live run; removed with the run.
- **Closed connections and refusals.** The crate logs nothing. It reports each to `Handler::closed` or `Handler::refusal`, and the caller decides whether to record it. Orbit keeps its present warning for a refused connection and its present audit rows.
