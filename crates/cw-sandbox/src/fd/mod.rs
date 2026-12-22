//! Handing a child chosen descriptors at fixed numbers.
//!
//! This is how a credential reaches a child that must not be able to open
//! it again by path: the mapping is applied between `fork` and `exec`, and
//! every descendant that does not close the number inherits it. Identity
//! travels on the descriptor, not on the environment or the process tree.

use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::Arc;

use crate::error::{Error, Result};

#[cfg(test)]
mod tests;

/// An open object handed to a child. It is shared, and stays open for as
/// long as anything holds it: the caller, a plan or ruleset it was given
/// to, or the command it was attached to.
pub type Source = Arc<dyn AsFd + Send + Sync>;

/// An already-open descriptor the parent hands a child at a fixed number.
#[derive(Clone)]
pub struct Inherited {
    /// The parent's open object. The command it is attached to holds it, so
    /// the child gets this object whatever the caller drops before the
    /// spawn. `exec` closes the parent's own number in the child when it is
    /// close-on-exec, as the standard library opens every descriptor.
    ///
    /// It also stays open in the parent until the command is dropped. A
    /// parent that waits for the end of a pipe whose other end it handed to
    /// the child drops the [`Command`] first, and every other holder of
    /// that end.
    pub source: Source,
    /// The number the child sees it at.
    pub target: RawFd,
}

impl fmt::Debug for Inherited {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Inherited")
            .field("source", &self.source.as_fd())
            .field("target", &self.target)
            .finish()
    }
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
/// child must sit above every target, as the Landlock ruleset's is moved to.
/// `landlock::tcp_connect_only` takes no targets and needs no copy: call it
/// on the command before this.
///
/// The hook holds every source, so each stays open in the parent until
/// `command` is dropped.
pub fn attach(command: &mut Command, fds: &[Inherited]) {
    if fds.is_empty() {
        return;
    }
    // Ask each source for its number before the fork: the caller's `AsFd`
    // must not run in the child. Its handle stays in the hook beside it.
    let held: Vec<(Source, RawFd, RawFd)> = fds
        .iter()
        .map(|fd| {
            let number = fd.source.as_fd().as_raw_fd();
            (Arc::clone(&fd.source), number, fd.target)
        })
        .collect();
    let above = fds.iter().map(|inherited| inherited.target).max();
    let above = above.map_or(0, |highest| highest.saturating_add(1));
    // Allocated here: the child must not allocate.
    let mut staged: Vec<RawFd> = vec![-1; held.len()];
    // SAFETY: the closure runs in the forked child before exec and issues only
    // async-signal-safe syscalls on descriptors the closure keeps open.
    unsafe {
        command.pre_exec(move || {
            for (copy, (_, source, _)) in staged.iter_mut().zip(&held) {
                // The copy closes on `exec`, and takes a free number, so it
                // overwrites nothing.
                *copy = libc::fcntl(*source, libc::F_DUPFD_CLOEXEC, above);
                if *copy < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for (copy, (_, _, target)) in staged.iter().zip(&held) {
                // A copy is above every target, so `dup2` always creates a
                // new descriptor, with close-on-exec clear.
                if libc::dup2(*copy, *target) < 0 {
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
pub(crate) fn clear_of(fd: OwnedFd, fds: &[Inherited]) -> Result<OwnedFd> {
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
