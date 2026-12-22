//! A process as the kernel names it: its pid and when it started.
//!
//! A pid alone is reused. Paired with the kernel's start time it names one
//! process for as long as the host stays up, so a caller can check that a
//! pid it read a moment ago still names the same process, and walk a parent
//! chain without stepping onto a pid that was recycled.
//!
//! Linux reads `/proc/<pid>/stat`; macOS asks `proc_pidinfo`. On any other
//! target nothing can be read and every query answers `None`.

#[cfg(target_os = "linux")]
#[expect(
    unsafe_code,
    reason = "pidfd_send_signal has no wrapper in std or libc"
)]
pub(crate) mod linux;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "proc_pidinfo is a libc call")]
pub(crate) mod macos;

/// A live process: its pid and its start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StartKey {
    /// The pid. It is an identity only together with `start`.
    pub pid: u32,
    /// The kernel's start time. On Linux, field 22 of `/proc/<pid>/stat`:
    /// clock ticks since boot. On macOS, the start second shifted left by
    /// twenty bits with the microseconds below it. Two keys compare; the
    /// number means nothing across hosts or reboots.
    pub start: u64,
}

/// What could be established about a pid.
///
/// A missing answer is not an absent process: a query can fail on a
/// process that is running. A caller that removes something when a process
/// is gone acts on [`Presence::Gone`] alone.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Presence {
    /// The kernel has no process with this pid.
    Gone,
    /// A process has this pid, and this is its start key. It may be a
    /// later process than the one a caller remembers.
    Running(StartKey),
    /// A process may have this pid: it could not be described, or the pid
    /// is not one a process can have.
    Unknown,
}

/// Whether `pid` names a process, and which.
///
/// Absence is the kernel's own answer to a signal that sends nothing, not
/// a failed read: `/proc` may be unmounted or hide a process that runs.
#[cfg(unix)]
#[expect(unsafe_code, reason = "kill with signal 0 is a libc call")]
pub(crate) fn presence(pid: u32) -> Presence {
    // Zero and negative numbers name process groups to `kill`.
    let Some(raw) = libc::pid_t::try_from(pid).ok().filter(|raw| *raw > 0) else {
        return Presence::Unknown;
    };
    // SAFETY: signal 0 delivers nothing; the call only looks the pid up.
    let found = unsafe { libc::kill(raw, 0) } == 0;
    if !found && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
        return Presence::Gone;
    }
    start_key(pid).map_or(Presence::Unknown, Presence::Running)
}

/// The start key of `pid`, while the kernel still describes that process.
///
/// `None` when the process is gone or cannot be read, and on a target that
/// is neither Linux nor macOS.
#[must_use]
pub fn start_key(pid: u32) -> Option<StartKey> {
    start_and_parent(pid).map(|(key, _parent)| key)
}

/// The start key and the parent pid of `pid`, from one read.
///
/// A caller that walks a parent chain checks each parent against the child
/// it came from: a parent that started after its child is a recycled pid.
/// `None` as for [`start_key`].
#[must_use]
pub fn start_and_parent(pid: u32) -> Option<(StartKey, u32)> {
    inspect(pid).map(|(start, parent)| (StartKey { pid, start }, parent))
}

fn inspect(pid: u32) -> Option<(u64, u32)> {
    #[cfg(target_os = "linux")]
    {
        linux::stat(pid).map(|stat| (stat.start, stat.parent))
    }
    #[cfg(target_os = "macos")]
    {
        macos::start_and_parent(pid)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = pid;
        None
    }
}
