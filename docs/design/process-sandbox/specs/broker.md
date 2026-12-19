# cw-sandbox — Broker contract

What `cw_sandbox::broker` promises once stage 2 lands, and what it leaves to the caller. It is Orbit's plugin broker with Orbit's request schema taken out. Read at orbit `77e31a430b`, under `crates/orbit-runtime/src/host/plugin/broker/`. Where a behaviour is marked *to establish*, Orbit's source was not read far enough to state it, and stage 2's review settles it before the release.

## 1. What it is for

A confined child sometimes needs something only the host may do: a call that needs a credential the sandbox hides, or a write outside the sandbox's roots. The broker lets the host offer such calls on a Unix socket without trusting anything the child says about itself. The child's environment, its arguments and the request body are claims ([STD-05](../../../standards/STD-05-security-boundaries/STD-05.md) §R1). The broker's answer to "who is calling" comes from the kernel.

## 2. The boundary

| The crate owns | The caller owns |
| --- | --- |
| the run directory, the socket and its cleanup | the parent directory the run directory is created under |
| the frame: a four-byte big-endian length, then the body | the body's format, its schema version and its meaning |
| the size cap, the timeouts and the concurrency bounds | the handler that performs a request |
| peer authentication against the anchor | what an authenticated peer may ask for |
| the reasons a request is refused before it reaches the handler | the bytes sent back for each of those reasons |
| the client transport: connect, one exchange, the server-identity check | the name of the variable that carries the socket path to the child |

The crate reads no body and writes none. Orbit's wire format therefore does not change: Orbit's handler still receives the JSON it defined, and Orbit renders `plugin_broker_busy`, `plugin_broker_request_too_large` and `plugin_broker_invalid_request` itself from the refusal the crate reports.

## 3. Surface

```rust
/// A private directory holding one run's socket.
pub struct RunSocket { /* … */ }
impl RunSocket {
    /// Create `<parent>/<random>/` at mode 0700 and reserve the socket path in it.
    pub fn create(parent: &Path) -> Result<Self, Error>;
    pub fn path(&self) -> &Path;
    /// Remove run directories under `parent` whose owning process is gone.
    pub fn sweep_orphaned(parent: &Path);
}

/// What a peer must be inside.
pub enum Anchor {
    /// Linux: the pid namespace led by a descendant of `sandbox_pid`.
    Namespace(/* … */),
    /// macOS: a descendant of the `sandbox-exec` process `sandbox_pid`.
    Ancestor(/* … */),
}
impl Anchor {
    pub fn for_sandbox(sandbox_pid: u32) -> Result<Self, Error>;
}

/// The caller's side of the server.
pub trait Handler: Send + Sync {
    /// Perform one authenticated request. `cancelled` turns true when the peer closes.
    fn call(&self, body: Vec<u8>, peer_pid: u32, cancelled: Arc<AtomicBool>) -> Vec<u8>;
    /// The body sent back when the crate refuses before `call`.
    fn refusal(&self, refusal: Refusal) -> Vec<u8>;
}

pub enum Refusal { Busy, TooLarge, InvalidFrame, Unauthenticated }

pub struct Server { /* … */ }
impl Server {
    pub fn bind(socket: &RunSocket, handler: Arc<dyn Handler>, limits: Limits) -> Result<Self, Error>;
    /// Name the sandbox peers must be inside. Connections wait for this, up to `limits.anchor_wait`.
    pub fn anchor(&self, anchor: Anchor);
    pub fn shutdown(self);
}

/// One request from inside the sandbox.
pub fn exchange(socket: &Path, body: &[u8], deadline: Duration) -> Result<Vec<u8>, Error>;
```

`Limits` carries Orbit's values as its defaults: 4 MiB a request and a response, 10 s for socket I/O, 10 s for the anchor, 4 calls in flight and 16 queued. The names above are the proposal; stage 2's port fixes them.

## 4. Guarantees

Each is ported from Orbit and each is a line in stage 2's security review.

1. **Only a peer inside the anchored sandbox reaches the handler.** The server checks the peer's user id against its own effective user id (`SO_PEERCRED` on Linux, `getpeereid` on macOS, `peer.rs:255`, `:291`). On Linux the peer's pid namespace must be the one led by the sandbox's namespace init, and the namespace is identified by its link, its leader's start time and the boot id, so a recycled namespace inode does not pass (`peer.rs:12`). On macOS the peer's parent chain must reach the `sandbox-exec` process the caller spawned, with start times in order, and an orphaned peer is refused.
2. **A recycled pid does not pass.** Where the kernel offers it (`SO_PEERPIDFD`, Linux 6.5 and later, `peer.rs:276`) the server holds a descriptor for the peer; otherwise it compares the peer's start time before and after. On macOS the pid comes from the peer's audit token (`LOCAL_PEERTOKEN`, `peer.rs:302`) and falls back to `LOCAL_PEERPID`.
3. **The peer is checked twice.** Once on accept and again after the request is read, immediately before the handler runs (`reauthenticate`), so a peer that exits or is replaced while its request is in flight is refused.
4. **Nothing is dispatched before the frame is valid.** The length is read and compared with the cap before any body is allocated, and a stream that does not open with a valid frame is refused (STD-05 §R18). One connection carries one exchange.
5. **Work is bounded.** Every read and write has a timeout. At most four calls run and sixteen wait; a seventeenth gets `Refusal::Busy`. A slow or silent peer cannot hold a worker longer than the I/O timeout.
6. **The socket is private to the user.** The run directory is created at `0700` one component at a time without following a link, records its owner's pid and start time, and is refused if its path does not fit `sun_path` (`socket.rs:33`, `:62`, `:228`). A sweep removes only directories whose recorded owner is no longer that process (`socket.rs:122`).
7. **The client knows who answered.** `exchange` checks that the server's user id is its own before it sends (`client.rs:468`, `:491`), and caps the response it will read (`client.rs:20`).
8. **A missing kernel facility is a refusal.** If the peer cannot be placed, because a query fails or the facility is absent, the connection is refused. It is never treated as authenticated.

## 5. What it does not promise

- **No protection from the same user outside the sandbox.** A process of the same user that is not confined can do what the handler does without asking. The broker separates a confined child from the host; it is not a boundary between two unconfined processes of one user (STD-05 §R5).
- **No secrecy of the socket path.** The path is not a credential. There is no bearer token: the random part of the directory name only avoids collisions (`socket.rs:5`).
- **No authorization.** The crate says where a peer is, not what it may do. The handler decides.
- **No confidentiality on the wire.** The socket is local and its directory private; the crate adds no encryption.
- **No fairness between peers inside one sandbox.** Every process in the anchored sandbox is the same peer to the broker.

## 6. Requirements on the host

| Platform | Needs | Without it |
| --- | --- | --- |
| Linux | `/proc` mounted; the sandbox in a pid namespace of its own; the namespace leader findable through `/proc/<pid>/task/<pid>/children` (`CONFIG_PROC_CHILDREN`) | the leader lookup finds no descendant and fails after five seconds (`orbit-runtime/src/stored/recovery_authority/worker.rs:255`), so no anchor is set and connections are refused when the anchor wait ends |
| Linux | `SO_PEERPIDFD` (6.5 and later) | the start-time comparison is used instead |
| macOS | the sandbox started by a `sandbox-exec` process the caller spawned and still holds | anchoring fails |

On Linux the anchor is a pid namespace (`peer.rs:39`), so the broker pairs with a Bubblewrap sandbox. A child confined by Landlock alone shares the host's pid namespace and cannot be anchored. That is Orbit's rule today and the port keeps it.

## 7. To establish in stage 2

The source inventory left these unread. Each becomes a test or a recorded gap before the stage's candidate is released.

- The mode of the socket file itself, beyond its directory's.
- Whether the server caps the size of a handler's response, as the client caps what it reads.
- What a worker thread does when the handler panics.
- A test for the refusal on a Linux kernel without `CONFIG_PROC_CHILDREN`, which the source implies and no test was found for.
- Whether `cw_fs::private_root` checks at least what Orbit's `create_private_dir_chain` checks.

## 8. Readers and size

A design that adds a record states who reads it and how large it grows.

- **The owner file.** One line, a pid and a start time, under each run directory. Read by the sweep and by nobody else. One per live run; removed with the run.
- **Refusals.** The crate logs nothing. A refusal is returned to the peer as the caller's bytes and reported to the caller through `Handler::refusal`, which decides whether to record it. Orbit keeps its present audit.
