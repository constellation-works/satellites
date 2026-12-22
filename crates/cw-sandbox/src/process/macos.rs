//! Reading a process from `proc_pidinfo`.

use std::mem::{MaybeUninit, size_of};

/// The low bits of a start time that hold its microseconds.
const MICROSECOND_BITS: u32 = 20;

/// The start time and parent pid of `pid`. A zombie is still described.
pub(super) fn start_and_parent(pid: u32) -> Option<(u64, u32)> {
    let info = bsd_info(pid)?;
    let microseconds = info.pbi_start_tvusec.min((1 << MICROSECOND_BITS) - 1);
    Some((
        (info.pbi_start_tvsec << MICROSECOND_BITS) | microseconds,
        info.pbi_ppid,
    ))
}

/// Whether `pid` names a process that has not exited.
pub(crate) fn is_running(pid: u32) -> bool {
    bsd_info(pid).is_some_and(|info| info.pbi_status != libc::SZOMB)
}

/// What the kernel holds on `pid`, a zombie included.
fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    let expected = i32::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    // SAFETY: `info` has `expected` writable bytes, and the trailing argument
    // asks for zombie records too.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            1,
            info.as_mut_ptr().cast(),
            expected,
        )
    };
    // SAFETY: libproc reported that it wrote the whole structure.
    (written == expected).then(|| unsafe { info.assume_init() })
}
