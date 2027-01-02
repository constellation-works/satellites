//! A per-run socket on which a host serves calls to its confined child.
//!
//! A confined child sometimes needs something only the host may do: a call
//! that needs a credential the sandbox hides, or a write outside the
//! sandbox's roots. The broker lets the host offer such calls on a Unix
//! socket without trusting anything the child says about itself. The
//! child's environment, its arguments and the request body are claims. The
//! answer to who is calling comes from the kernel.
//!
//! The host creates a [`RunSocket`], binds a [`Server`] on it with its
//! [`Handler`], spawns the sandbox and names it with [`Server::anchor`].
//! Inside the sandbox the child calls [`exchange`] with the socket's path.
//! How the path reaches the child is the caller's: it is not a credential.
//!
//! The crate carries opaque bytes: a four-byte big-endian length, then the
//! body. It reads no body and writes none. What a request means, what an
//! authenticated peer may ask for, and the two refusals' bytes are the
//! handler's.
//!
//! What happens to a connection, in order:
//!
//! 1. The socket's blocking mode and its read and write timeouts are set. On
//!    failure it is closed, and the handler is not told.
//! 2. The server waits for the anchor, up to [`Limits::anchor_wait`].
//!    Without one the connection is closed ([`Closed::NoAnchor`]).
//! 3. The peer is authenticated against the anchor. A peer that fails is
//!    closed ([`Closed::Unauthenticated`]) and learns nothing.
//! 4. The connection is admitted if there is room, or answered with the
//!    handler's bytes for [`Refusal::Busy`] without its request being read.
//!    A connection the queue cannot take is closed, and the handler is not
//!    told.
//! 5. A worker takes the connection. If the server has stopped, it is closed
//!    and the handler is not told. Otherwise the worker reads one frame against
//!    a deadline that starts when it takes the connection. A frame over the cap
//!    is answered with the handler's bytes for [`Refusal::TooLarge`]; an
//!    incomplete or late one is closed ([`Closed::IncompleteRequest`]).
//! 6. The peer is authenticated again. A peer that changed is closed
//!    ([`Closed::PeerChanged`]).
//! 7. A cancellation watcher pipe and thread are started. On failure the
//!    connection is closed without calling [`Handler::call`] and the error
//!    is reported to [`Handler::watcher_failed`].
//! 8. The body goes to [`Handler::call`], and what it returns is written
//!    back. A failed write is ignored.
//!
//! The broker separates a confined child from its host. It is not a
//! boundary between two unconfined processes of one user, it authorizes
//! nothing, and the socket's path is not a secret.

#[expect(
    unsafe_code,
    reason = "connecting with a deadline and reading the server's user id are libc calls"
)]
mod client;
mod frame;
#[expect(
    unsafe_code,
    reason = "peer credentials are read with getsockopt and getpeereid"
)]
mod peer;
#[expect(unsafe_code, reason = "the listener waits with poll")]
mod server;
mod socket;
#[cfg(test)]
mod tests;

pub use client::{ExchangeError, Response, Timing, exchange};
pub use peer::Anchor;
pub use server::{Closed, Handler, Limits, Refusal, Request, Server};
pub use socket::{Kept, RunSocket, Sweep};
