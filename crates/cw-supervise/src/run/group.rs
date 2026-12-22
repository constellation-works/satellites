//! The child's process group: watched, signalled and reaped, with a drop
//! guard that sweeps it on a panic or an early return.

mod collector;
#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "Darwin process group enumeration requires libc")]
mod darwin;
#[cfg(test)]
mod tests;

use rustix::io::Errno;
use rustix::process::{
    Pid, Signal, WaitId, WaitIdOptions, getpgid, kill_process, kill_process_group, waitid,
};
use std::io;
use std::process::{Child, ExitStatus};
use std::thread;
use std::time::{Duration, Instant};

pub(super) use collector::Reservation;

/// The first wait between two looks at the leader; it doubles to [`POLL_MAX`].
pub(super) const POLL_MIN: Duration = Duration::from_millis(1);

/// The longest wait between two looks at the leader.
pub(super) const POLL_MAX: Duration = Duration::from_millis(20);

/// How long the leader gets to exit after the final `SIGKILL` before it is
/// transferred to the collector.
const REAP_WAIT: Duration = Duration::from_secs(2);

/// A spawned child that leads its own process group. Until [`Group::reap`]
/// takes it, dropping the guard sweeps the group and reaps the leader.
pub(super) struct Group {
    child: Option<Child>,
    /// The collector's place for a late leader, given up once it is known
    /// that none will be needed.
    reservation: Option<Reservation>,
    #[cfg(test)]
    miss_exit: bool,
    #[cfg(test)]
    deny_kill: bool,
    /// Report every `SIGKILL` to the group as refused, without sending it.
    #[cfg(test)]
    refuse_kill: bool,
    /// The kernel or another waiter reaped the leader: its id may be reused,
    /// so nothing is signalled any more.
    reaped_elsewhere: bool,
}

impl Group {
    pub(super) fn new(child: Child, reservation: Reservation) -> Self {
        Self {
            child: Some(child),
            reservation: Some(reservation),
            #[cfg(test)]
            miss_exit: false,
            #[cfg(test)]
            deny_kill: false,
            #[cfg(test)]
            refuse_kill: false,
            reaped_elsewhere: false,
        }
    }

    /// Give stopped group members a chance to act on the pending SIGTERM.
    pub(super) fn polite_stop(&self) {
        // A failure here is met by the SIGKILL and the reap that follow.
        let _ = self.signal(Signal::TERM);
        let _ = self.signal(Signal::CONT);
    }

    /// Signal the whole group, never after the reap: only while the leader
    /// is held and not reaped elsewhere. Whether the signal was sent.
    fn signal(&self, signal: Signal) -> Result<(), Errno> {
        if self.reaped_elsewhere {
            return Err(Errno::CHILD);
        }
        let Some(child) = &self.child else {
            return Err(Errno::CHILD);
        };
        #[cfg(test)]
        if self.refuse_kill && signal == Signal::KILL {
            return Err(Errno::PERM);
        }
        kill_process_group(Pid::from_child(child), signal)
    }

    /// Whether the held leader is now in another group than the one it was
    /// spawned to lead. A leader that cannot be asked counts as in its own.
    fn leader_left_the_group(&self) -> bool {
        if self.reaped_elsewhere {
            return false;
        }
        self.child.as_ref().is_some_and(|child| {
            let leader = Pid::from_child(child);
            getpgid(Some(leader)).is_ok_and(|group| group != leader)
        })
    }

    /// Whether the group signal left nothing but the leader. On Linux a fork
    /// that meets a group signal starts over, so a signal that was sent
    /// reached every member.
    #[cfg(not(target_os = "macos"))]
    fn group_cleared(
        &self,
        signal: Result<(), Errno>,
        leader_had_exited: bool,
        _until: Instant,
    ) -> bool {
        match signal {
            Ok(()) => true,
            // With a live leader, ESRCH means it left its group.
            Err(Errno::SRCH) => leader_had_exited,
            Err(_) => false,
        }
    }

    /// The leader, while it is held.
    pub(super) fn child_mut(&mut self) -> Option<&mut Child> {
        self.child.as_mut()
    }

    /// Whether the leader has exited, leaving it unreaped so the group's id
    /// stays this run's. A stopped leader has not exited.
    pub(super) fn leader_exited(&mut self) -> bool {
        if self.reaped_elsewhere {
            return true;
        }
        let Some(child) = &self.child else {
            return true;
        };
        let pid = Pid::from_child(child);
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        match waitid(WaitId::Pid(pid), options) {
            // macOS can report a stopped leader to this exit wait, so only a
            // status that says the leader ended counts.
            Ok(Some(status)) => status.exited() || status.killed() || status.dumped(),
            Ok(None) | Err(Errno::INTR) => false,
            Err(Errno::CHILD) => {
                self.reaped_elsewhere = true;
                true
            }
            // Any other failure is retried at the next poll; every wait on
            // the leader is bounded.
            Err(_) => false,
        }
    }

    /// Wait until the leader exits (true) or `until` passes (false).
    pub(super) fn wait_for_leader(&mut self, until: Instant) -> bool {
        #[cfg(test)]
        if self.miss_exit {
            return false;
        }
        let mut poll = POLL_MIN;
        loop {
            if self.leader_exited() {
                return true;
            }
            let now = Instant::now();
            if now >= until {
                return false;
            }
            thread::sleep(poll.min(until - now));
            poll = (poll * 2).min(POLL_MAX);
        }
    }

    /// Sweep before any consuming wait, including on error and unwind.
    pub(super) fn reap(&mut self) -> Option<Reaped> {
        self.child.as_ref()?;
        // One deadline for the group and the leader.
        let until = Instant::now() + REAP_WAIT;
        let group_swept = self.sweep(until);
        self.wait_for_leader(until);
        let mut child = self.child.take()?;
        // A missed exit probe must never discard a waitable child.
        let result = if self.reaped_elsewhere {
            Err(io::Error::from_raw_os_error(libc::ECHILD))
        } else {
            child.try_wait()
        };
        // Dropped here when the leader is collected: the place is free
        // while the run drains its output.
        if let Some(mut reservation) = self.reservation.take()
            && !collected(&result)
        {
            reservation.transfer(child);
        }
        let status = result.transpose();
        let swept = group_swept && matches!(status, Some(Ok(_)));
        Some(Reaped { status, swept })
    }

    fn sweep(&mut self, until: Instant) -> bool {
        #[cfg(test)]
        if self.deny_kill {
            return false;
        }
        let leader_had_exited = self.leader_exited();
        // Read before the signal: a leader in another group is not reached
        // by it, whatever the signal finds in the group it left.
        let leader_left = self.leader_left_the_group();
        let signalled = self.signal(Signal::KILL);
        if !self.reaped_elsewhere
            && let Some(child) = &self.child
        {
            let _ = kill_process(Pid::from_child(child), Signal::KILL);
        }
        !leader_left && self.group_cleared(signalled, leader_had_exited, until)
    }

    /// Whether the group comes to hold nothing but its exited leader by
    /// `until`, signalling it again while it holds more.
    ///
    /// On macOS a group signal walks the members of that moment, and a child
    /// whose fork is not finished is not one yet, so what the signal returned
    /// does not decide: the kernel's list of members does. A process ends
    /// only after its fork has put the child in the group, and every member
    /// that could still fork is on the list, so a list with only the exited
    /// leader is final. The leader stays unreaped, so the group's id cannot
    /// be reused while it is signalled.
    #[cfg(target_os = "macos")]
    fn group_cleared(
        &mut self,
        _signal: Result<(), Errno>,
        _leader_had_exited: bool,
        until: Instant,
    ) -> bool {
        if !self.wait_for_leader(until) || self.reaped_elsewhere {
            return false;
        }
        let Some(leader) = self.child.as_ref().map(Pid::from_child) else {
            return false;
        };
        let mut poll = POLL_MIN;
        loop {
            if darwin::only_exited_leader(leader) {
                return true;
            }
            let now = Instant::now();
            // Looked at again before each signal: a leader reaped elsewhere
            // no longer holds the group's id.
            self.leader_exited();
            if now >= until || self.reaped_elsewhere {
                return false;
            }
            let _ = self.signal(Signal::KILL);
            thread::sleep(poll.min(until - now));
            poll = (poll * 2).min(POLL_MAX);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.reap();
    }
}

/// What the final sweep and reap found.
pub(super) struct Reaped {
    /// The leader's exit status; `None` when it was not reaped within
    /// [`REAP_WAIT`] and the collector owns it.
    pub(super) status: Option<io::Result<ExitStatus>>,
    /// Nothing but the leader was left in the group, as far as the platform
    /// tells, and the leader was reaped.
    pub(super) swept: bool,
}

/// Only a status or ECHILD proves there is no further wait to perform.
fn collected(result: &io::Result<Option<ExitStatus>>) -> bool {
    match result {
        Ok(status) => status.is_some(),
        Err(error) => error.raw_os_error() == Some(libc::ECHILD),
    }
}
