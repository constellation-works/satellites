//! The libc boundary for checking a Darwin process group's membership.

use rustix::process::Pid;
use std::ptr;

/// Check that the group's only member is its already exited, unreaped leader.
pub(super) fn only_exited_leader(leader: Pid) -> bool {
    // Darwin can refuse SIGKILL with EPERM for a group of zombies. Take one
    // membership snapshot and require it to contain only the known zombie.
    // A separate state lookup for another pid can miss a fork between the
    // snapshot and the lookup. Two slots suffice to detect any other member.
    let mut members: [libc::pid_t; 2] = [0; 2];
    let Ok(buffer_size) = size_of_val(&members).try_into() else {
        return false;
    };
    let leader = leader.as_raw_nonzero().get();
    // SAFETY: members is a writable, aligned buffer of buffer_size bytes.
    let count =
        unsafe { libc::proc_listpgrppids(leader, ptr::from_mut(&mut members).cast(), buffer_size) };
    count == 1 && members[0] == leader
}
