//! Handing a child chosen descriptors at fixed numbers.
//!
//! This is how a credential reaches a child that must not be able to open
//! it again by path: the mapping is applied between `fork` and `exec`, and
//! every descendant that does not close the number inherits it. Identity
//! travels on the descriptor, not on the environment or the process tree.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;

use crate::error::{Error, Result};

/// An already-open descriptor the parent hands a child at a fixed number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inherited {
    /// The parent's descriptor. The caller keeps it open until the child
    /// has been spawned; `exec` closes the parent's own copy in the child.
    pub source: RawFd,
    /// The number the child sees it at.
    pub target: RawFd,
}

/// Map `fds` into `command`'s child before `exec`.
///
/// Registered as a `pre_exec` hook, so it runs after the standard streams
/// are on 0, 1 and 2. Every source is first copied above the highest
/// target, so each target gets what its source named before any mapping
/// ran, in whatever order the pairs are given. A target that collides with
/// one of the parent's own close-on-exec descriptors closes it early, which
/// `exec` would have done anyway; a caller therefore picks targets above the
/// standard streams. A descriptor the caller opens for its own use in the
/// child must sit above every target: see [`clear_of`].
/// `landlock::tcp_connect_only` takes no targets and needs no copy: call it
/// on the command before this.
pub fn attach(command: &mut Command, fds: &[Inherited]) {
    if fds.is_empty() {
        return;
    }
    let fds = fds.to_vec();
    let above = fds.iter().map(|inherited| inherited.target).max();
    let above = above.map_or(0, |highest| highest.saturating_add(1));
    // Allocated here: the child must not allocate.
    let mut staged: Vec<RawFd> = vec![-1; fds.len()];
    // SAFETY: the closure runs in the forked child before exec and issues only
    // async-signal-safe syscalls on descriptors the parent still holds open.
    unsafe {
        command.pre_exec(move || {
            for (copy, fd) in staged.iter_mut().zip(&fds) {
                // The copy closes on `exec`, and takes a free number, so it
                // overwrites nothing.
                *copy = libc::fcntl(fd.source, libc::F_DUPFD_CLOEXEC, above);
                if *copy < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for (copy, fd) in staged.iter().zip(&fds) {
                // A copy is above every target, so `dup2` always creates a
                // new descriptor, with close-on-exec clear.
                if libc::dup2(*copy, fd.target) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// Move `fd` above every number [`attach`] overwrites, keeping it
/// close-on-exec.
///
/// A descriptor the parent opened for its own use in the child, such as a
/// Landlock ruleset, is read after the remap has run, because `pre_exec`
/// hooks run in registration order. Sitting on a target number means the
/// later hook reads the inherited descriptor instead of what it opened. The
/// collision is the likely case, not a remote one: freeing a target number
/// leaves a hole, and the next descriptor opened takes the lowest free
/// number. A descriptor already above every target is returned as it is.
///
/// # Errors
///
/// [`Error::Kernel`] when the descriptor cannot be duplicated.
pub fn clear_of(fd: OwnedFd, fds: &[Inherited]) -> Result<OwnedFd> {
    let Some(ceiling) = fds.iter().map(|inherited| inherited.target).max() else {
        return Ok(fd);
    };
    if fd.as_raw_fd() > ceiling {
        return Ok(fd);
    }
    // SAFETY: `fd` is an open descriptor this scope owns. `F_DUPFD_CLOEXEC`
    // returns the lowest free number at or above `ceiling + 1`, close-on-exec
    // already set, so the duplicate keeps the flag the original was created
    // with and never leaks into an unrelated child.
    let moved = unsafe {
        libc::fcntl(
            fd.as_raw_fd(),
            libc::F_DUPFD_CLOEXEC,
            ceiling.saturating_add(1),
        )
    };
    if moved < 0 {
        return Err(Error::Kernel {
            action: "move a descriptor clear of the child's inherited descriptors",
            source: io::Error::last_os_error(),
        });
    }
    // SAFETY: `moved` is a freshly duplicated descriptor owned by this scope;
    // the original closes when `fd` drops at the end of the call.
    Ok(unsafe { OwnedFd::from_raw_fd(moved) })
}
