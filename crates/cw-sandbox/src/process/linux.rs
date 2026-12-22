//! Reading a process from `/proc`, and finding the pid namespace beneath one.

#![expect(
    clippy::disallowed_methods,
    reason = "the /proc adapter: it reads kernel files and links, which cw-fs, built for \
              owner-only files, does not do"
)]

use std::fs;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

/// The pids one pass of the leader search looks at before it starts again.
const LEADER_SCAN: usize = 256;

/// How long the leader search waits for the namespace to exist.
const LEADER_WAIT: Duration = Duration::from_secs(5);

/// The pause between two passes of the leader search.
const LEADER_POLL: Duration = Duration::from_millis(10);

/// The fields of `/proc/<pid>/stat` this crate reads.
pub(crate) struct Stat {
    /// The run state: `Z` for a zombie.
    pub(crate) state: char,
    /// The parent pid.
    pub(crate) parent: u32,
    /// The start time, in clock ticks since boot.
    pub(crate) start: u64,
}

/// `/proc/<pid>/stat`, or `None` when the process is gone or unreadable.
pub(crate) fn stat(pid: u32) -> Option<Stat> {
    parse_stat(&fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// The link that names the pid namespace `pid` runs in.
pub(crate) fn namespace_link(pid: u32) -> io::Result<PathBuf> {
    fs::read_link(format!("/proc/{pid}/ns/pid"))
}

/// What names the pid namespace `leader` leads, for the whole life of that
/// namespace: its link, the leader's start time and the boot id.
///
/// A namespace ends when its leader does, and a recycled namespace inode
/// comes with a new leader, so the three together are never reused.
pub(crate) fn namespace_key(leader: u32) -> io::Result<String> {
    let link = namespace_link(leader)?;
    let text = fs::read_to_string(format!("/proc/{leader}/stat"))?;
    let start = parse_stat(&text)
        .map(|stat| stat.start)
        .ok_or_else(|| io::Error::other("the namespace leader's start time is unreadable"))?;
    let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
    Ok(format!("{}:{start}:{}", link.display(), boot.trim()))
}

/// The host pid of the leader of the pid namespace created beneath
/// `root_pid`: the first descendant that is pid 1 of a namespace other than
/// the caller's. Waits up to five seconds for it to exist.
///
/// The walk reads `/proc/<pid>/task/<pid>/children`, which a kernel built
/// without `CONFIG_PROC_CHILDREN` does not have: there no descendant is
/// found and the search fails when the wait ends.
pub(crate) fn namespace_leader(root_pid: u32) -> io::Result<u32> {
    let own = fs::read_link("/proc/self/ns/pid")?;
    let deadline = Instant::now() + LEADER_WAIT;
    loop {
        let mut pending = vec![root_pid];
        for _ in 0..LEADER_SCAN {
            let Some(pid) = pending.pop() else { break };
            if namespace_link(pid).is_ok_and(|link| link != own) && leads_a_namespace(pid) {
                return Ok(pid);
            }
            if let Ok(children) = fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")) {
                pending.extend(
                    children
                        .split_whitespace()
                        .filter_map(|value| value.parse::<u32>().ok()),
                );
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "no pid namespace leader was found beneath the process",
            ));
        }
        thread::sleep(LEADER_POLL);
    }
}

/// Probe a pidfd with signal 0: an error means the process it names is gone
/// or cannot be signalled.
pub(crate) fn probe(pidfd: BorrowedFd<'_>) -> io::Result<()> {
    // SAFETY: a valid borrowed pidfd, signal 0, no siginfo and no flags.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            pidfd.as_raw_fd(),
            0,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether `pid` is pid 1 of the innermost pid namespace it is in.
fn leads_a_namespace(pid: u32) -> bool {
    fs::read_to_string(format!("/proc/{pid}/status")).is_ok_and(|status| {
        status
            .lines()
            .any(|line| line.starts_with("NSpid:") && line.split_whitespace().last() == Some("1"))
    })
}

fn parse_stat(text: &str) -> Option<Stat> {
    // The command name, field 2, may hold spaces and `)`, so the line is cut
    // at its last `)`. What follows starts at field 3: the state, then the
    // parent pid, and the start time seventeen fields after that.
    let (_, tail) = text.rsplit_once(')')?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    Some(Stat {
        state: fields.first()?.chars().next()?,
        parent: fields.get(1)?.parse().ok()?,
        start: fields.get(19)?.parse().ok()?,
    })
}

#[cfg(test)]
mod tests;
