//! The libc boundary for querying and replacing a signal action.

use rustix::process::Signal;
use std::io;
use std::mem::MaybeUninit;
use std::ptr;

/// Query the action, optionally replacing it and returning what was there.
pub(super) fn change(signal: Signal, new: Option<&libc::sigaction>) -> io::Result<libc::sigaction> {
    let mut previous = MaybeUninit::<libc::sigaction>::zeroed();
    let new = new.map_or(ptr::null(), ptr::from_ref);
    // SAFETY: the new action is null or initialized and valid for this call.
    // On success libc has written the old action into previous.
    unsafe {
        if libc::sigaction(signal.as_raw(), new, previous.as_mut_ptr()) == 0 {
            Ok(previous.assume_init())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

/// Clear the mask of signals to block while a handler runs.
pub(super) fn empty_mask(mask: &mut libc::sigset_t) -> io::Result<()> {
    // SAFETY: mask points to writable storage for one libc signal set.
    if unsafe { libc::sigemptyset(ptr::from_mut(mask)) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
