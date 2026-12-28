//! Who is on the other end of a connection, as the kernel reports it.
//!
//! The server authenticates each connection, never a secret the client
//! presents: a confined process can read its own environment, and on macOS
//! the environment of other processes of the same user. The kernel names the
//! connecting process, and the server accepts it only when it runs as the
//! server's own user inside the sandbox the caller spawned.
//!
//! - **Linux.** The sandbox is a pid namespace. The peer's
//!   `/proc/<pid>/ns/pid` must be the namespace whose leader was found
//!   beneath the sandbox process, and that leader must still be the same
//!   process, so a recycled namespace inode does not pass. `SO_PEERPIDFD`
//!   pins the peer where the kernel has it, so a recycled pid cannot be
//!   substituted between the credential read and the namespace read.
//! - **macOS.** There are no pid namespaces. The peer's parent chain, with
//!   each parent's start time checked against its child's, must reach the
//!   sandbox process. An orphan reparented to `launchd` fails closed.

use std::io;
#[cfg(target_os = "linux")]
use std::os::fd::{AsFd as _, FromRawFd as _, OwnedFd};
use std::os::fd::{AsRawFd as _, RawFd};
use std::os::unix::net::UnixStream;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

use crate::error::{Error, Result};
#[cfg(target_os = "linux")]
use crate::process::linux;
#[cfg(any(
    target_os = "macos",
    test,
    all(target_os = "linux", feature = "test-support")
))]
use crate::process::start_and_parent;
use crate::process::{StartKey, start_key};

/// Parent links followed before an ancestry walk gives up.
#[cfg(any(
    target_os = "macos",
    test,
    all(target_os = "linux", feature = "test-support")
))]
const MAX_ANCESTRY_DEPTH: usize = 256;

/// What a peer must be inside: the sandbox the caller spawned.
///
/// On Linux it is the pid namespace led by a descendant of the sandbox
/// process, which is how a Bubblewrap sandbox appears from the host. A
/// child confined by Landlock alone shares the host's pid namespace and
/// cannot be anchored. On macOS it is the `sandbox-exec` process itself, and
/// a peer must descend from it.
#[cfg_attr(
    not(feature = "test-support"),
    doc = "
The default build excludes the test-only ancestor constructor.

```compile_fail,E0599
use cw_sandbox::broker::Anchor;
let _ = Anchor::for_ancestor(std::process::id());
```"
)]
#[derive(Debug)]
pub struct Anchor(Inner);

impl Anchor {
    /// The anchor for the sandbox process the caller spawned and still
    /// holds.
    ///
    /// On Linux this waits up to five seconds for a pid namespace to appear
    /// beneath `sandbox_pid`. It needs `/proc` and a kernel built with
    /// `CONFIG_PROC_CHILDREN`.
    ///
    /// # Errors
    ///
    /// [`Error::Anchor`] when no namespace leader is found beneath the
    /// process, when the process has already exited, or on a target that is
    /// neither Linux nor macOS. [`Error::Kernel`] when the leader was found
    /// and its namespace could not be read.
    pub fn for_sandbox(sandbox_pid: u32) -> Result<Self> {
        #[cfg(target_os = "linux")]
        {
            let leader = linux::namespace_leader(sandbox_pid).map_err(|_error| Error::Anchor {
                pid: sandbox_pid,
                reason: "no pid namespace leader was found beneath it through /proc",
            })?;
            Namespace::led_by(leader)
                .map(|namespace| Self(Inner::Namespace(namespace)))
                .map_err(|source| Error::Kernel {
                    action: "read the sandbox's pid namespace",
                    source,
                })
        }
        #[cfg(target_os = "macos")]
        {
            Self::ancestor(sandbox_pid)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Err(Error::Anchor {
                pid: sandbox_pid,
                reason: "peers are authenticated only on Linux and macOS",
            })
        }
    }

    /// Anchor a test broker to a process and its descendants on Linux or macOS.
    ///
    /// **Tests only.** Ancestry is weaker than a Linux PID namespace. Keep the
    /// `test-support` feature out of production builds and use [`Self::for_sandbox`]
    /// for confined peers. Cargo unifies features, so check the production
    /// dependency graph. The server still checks the user and process identity.
    ///
    /// # Errors
    ///
    /// [`Error::Anchor`] if the process cannot be identified or the platform
    /// does not support ancestry checks.
    #[cfg(feature = "test-support")]
    pub fn for_ancestor(pid: u32) -> Result<Self> {
        Self::ancestor(pid)
    }

    #[cfg(any(target_os = "macos", feature = "test-support"))]
    fn ancestor(pid: u32) -> Result<Self> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            start_key(pid)
                .map(|key| Self(Inner::Ancestor(key)))
                .ok_or(Error::Anchor {
                    pid,
                    reason: "it exited before it could be identified",
                })
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Err(Error::Anchor {
                pid,
                reason: "peers are authenticated only on Linux and macOS",
            })
        }
    }

    fn admits(&self, pid: u32) -> Result<(), String> {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            match &self.0 {
                #[cfg(target_os = "linux")]
                Inner::Namespace(namespace) => namespace.admits(pid),
                #[cfg(any(target_os = "macos", feature = "test-support"))]
                Inner::Ancestor(sandbox) => descends_from(pid, *sandbox),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = pid;
            Err("peers are authenticated only on Linux and macOS".to_owned())
        }
    }
}

#[derive(Debug)]
enum Inner {
    /// The pid namespace of the sandbox.
    #[cfg(target_os = "linux")]
    Namespace(Namespace),
    /// The macOS sandbox process or an explicit test ancestor.
    #[cfg(any(
        target_os = "macos",
        all(target_os = "linux", feature = "test-support")
    ))]
    Ancestor(StartKey),
}

/// A pid namespace, named by its leader as the host sees it.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct Namespace {
    leader: u32,
    key: String,
    link: PathBuf,
}

#[cfg(target_os = "linux")]
impl Namespace {
    fn led_by(leader: u32) -> io::Result<Self> {
        let link = linux::namespace_link(leader)?;
        let key = linux::namespace_key(leader)?;
        Ok(Self { leader, key, link })
    }

    fn admits(&self, pid: u32) -> Result<(), String> {
        let link = linux::namespace_link(pid)
            .map_err(|error| format!("peer pid namespace unreadable: {error}"))?;
        if link != self.link {
            return Err(format!(
                "peer pid namespace {} is not the sandbox's",
                link.display()
            ));
        }
        // The namespace lives exactly as long as its leader. A leader with
        // the same start identity proves the inode still names this
        // namespace and not a later one that reused it.
        if linux::namespace_key(self.leader).ok().as_deref() != Some(&self.key) {
            return Err("the sandbox's pid namespace has ended".to_owned());
        }
        Ok(())
    }
}

/// A connected peer as the kernel identified it at accept.
#[derive(Debug)]
pub(crate) struct Peer {
    pub(crate) pid: u32,
    pub(crate) start: StartKey,
    #[cfg(target_os = "linux")]
    pub(crate) pidfd: Option<OwnedFd>,
}

/// Why a peer was not accepted. For the caller's log; never sent to the peer.
#[derive(Debug)]
pub(crate) struct Rejection {
    pub(crate) pid: Option<u32>,
    pub(crate) reason: String,
}

impl Rejection {
    fn new(pid: Option<u32>, reason: impl Into<String>) -> Self {
        Self {
            pid,
            reason: reason.into(),
        }
    }
}

/// Identify the peer of `stream` and check that it is inside `anchor`.
pub(crate) fn authenticate(stream: &UnixStream, anchor: &Anchor) -> Result<Peer, Rejection> {
    let fd = stream.as_raw_fd();
    let (pid, uid) = peer_credentials(fd)
        .map_err(|error| Rejection::new(None, format!("peer credentials unavailable: {error}")))?;
    let euid = effective_uid();
    if uid != euid {
        return Err(Rejection::new(
            Some(pid),
            format!("peer uid {uid} is not the server's uid {euid}"),
        ));
    }
    if pid == 0 {
        return Err(Rejection::new(
            None,
            "peer is not visible from the server's pid namespace",
        ));
    }
    #[cfg(target_os = "linux")]
    let pidfd = peer_pidfd(fd);
    let start = start_key(pid).ok_or_else(|| Rejection::new(Some(pid), "peer exited"))?;
    let peer = Peer {
        pid,
        start,
        #[cfg(target_os = "linux")]
        pidfd,
    };
    reauthenticate(&peer, anchor)?;
    Ok(peer)
}

/// Check an authenticated peer again, after its request was read and before
/// anything acts on it. A peer that exited in between is refused.
pub(crate) fn reauthenticate(peer: &Peer, anchor: &Anchor) -> Result<(), Rejection> {
    anchor
        .admits(peer.pid)
        .map_err(|reason| Rejection::new(Some(peer.pid), reason))?;
    // The membership reads above went through a pid. Confirm it still names
    // the process that connected: a live pidfd, or an unchanged start time.
    if !peer_unchanged(peer) {
        return Err(Rejection::new(Some(peer.pid), "peer exited"));
    }
    Ok(())
}

/// The user id this process acts as.
pub(crate) fn effective_uid() -> u32 {
    // SAFETY: `geteuid` only reads the calling process's credentials.
    unsafe { libc::geteuid() }
}

/// The size of `T` as the length of a socket option or address.
pub(crate) fn option_len<T>() -> libc::socklen_t {
    libc::socklen_t::try_from(size_of::<T>()).unwrap_or(libc::socklen_t::MAX)
}

/// Walk `pid`'s parent chain to `sandbox`. Each parent must have started no
/// later than its child, so a recycled parent pid ends the walk.
#[cfg(any(
    target_os = "macos",
    test,
    all(target_os = "linux", feature = "test-support")
))]
pub(crate) fn descends_from(pid: u32, sandbox: StartKey) -> Result<(), String> {
    let (mut current, mut parent) =
        start_and_parent(pid).ok_or_else(|| "peer exited".to_owned())?;
    for _ in 0..MAX_ANCESTRY_DEPTH {
        if current == sandbox {
            return Ok(());
        }
        if current.pid == sandbox.pid {
            return Err("the sandbox process has ended".to_owned());
        }
        if parent <= 1 || parent == current.pid {
            return Err("peer does not descend from the sandbox process".to_owned());
        }
        let (next, next_parent) = start_and_parent(parent)
            .ok_or_else(|| "peer ancestry ended at an exited process".to_owned())?;
        if next.start > current.start {
            return Err("peer ancestry passes through a reused pid".to_owned());
        }
        current = next;
        parent = next_parent;
    }
    Err("peer ancestry is deeper than the broker follows".to_owned())
}

/// Whether the process that connected is still running. An exited process
/// keeps its pid and start time until its parent reaps it, so its state is
/// checked as well.
pub(crate) fn peer_unchanged(peer: &Peer) -> bool {
    #[cfg(target_os = "linux")]
    {
        // Signal 0 probes permission and existence: any error, `EPERM`
        // included, rejects the peer.
        if peer
            .pidfd
            .as_ref()
            .is_some_and(|pidfd| linux::probe(pidfd.as_fd()).is_err())
        {
            return false;
        }
        if linux::stat(peer.pid).is_none_or(|stat| stat.state == 'Z') {
            return false;
        }
    }
    #[cfg(target_os = "macos")]
    if !crate::process::macos::is_running(peer.pid) {
        return false;
    }
    start_key(peer.pid) == Some(peer.start)
}

/// The peer's host pid and effective user id.
#[cfg(target_os = "linux")]
fn peer_credentials(fd: RawFd) -> io::Result<(u32, u32)> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut length = option_len::<libc::ucred>();
    // SAFETY: the buffer and its length describe `credentials` exactly.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &raw mut length,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    if length as usize != size_of::<libc::ucred>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid peer credentials",
        ));
    }
    Ok((u32::try_from(credentials.pid).unwrap_or(0), credentials.uid))
}

/// A pidfd for the peer, on kernels with `SO_PEERPIDFD` (Linux 6.5 and later).
#[cfg(target_os = "linux")]
fn peer_pidfd(fd: RawFd) -> Option<OwnedFd> {
    let mut pidfd: libc::c_int = -1;
    let mut length = option_len::<libc::c_int>();
    // SAFETY: the buffer and its length describe `pidfd` exactly.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERPIDFD,
            (&raw mut pidfd).cast(),
            &raw mut length,
        )
    };
    // SAFETY: on success the kernel returned a new descriptor this call owns.
    (rc == 0 && pidfd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(pidfd) })
}

/// The peer's pid, from its audit token or else `LOCAL_PEERPID`, and its
/// effective user id.
#[cfg(target_os = "macos")]
fn peer_credentials(fd: RawFd) -> io::Result<(u32, u32)> {
    let mut uid: libc::uid_t = 0;
    let mut gid: libc::gid_t = 0;
    // SAFETY: both out-pointers are valid for writes.
    if unsafe { libc::getpeereid(fd, &raw mut uid, &raw mut gid) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // `audit_token_t` is eight 32-bit words; the pid is word 5.
    let mut token = [0u32; 8];
    let mut length = option_len::<[u32; 8]>();
    // SAFETY: the buffer and its length describe `token` exactly.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERTOKEN,
            token.as_mut_ptr().cast(),
            &raw mut length,
        )
    };
    if rc == 0 && length as usize == size_of_val(&token) {
        return Ok((token[5], uid));
    }
    let mut pid: libc::pid_t = 0;
    let mut length = option_len::<libc::pid_t>();
    // SAFETY: the buffer and its length describe `pid` exactly.
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &raw mut length,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((u32::try_from(pid).unwrap_or(0), uid))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn peer_credentials(_fd: RawFd) -> io::Result<(u32, u32)> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "peer credentials are read only on Linux and macOS",
    ))
}
