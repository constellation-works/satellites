//! The libc boundary for querying and replacing a signal action.

use rustix::process::Signal;
use std::io;
use std::mem::MaybeUninit;
use std::ptr;

/// The action installed for `signal`.
pub(super) fn query(signal: Signal) -> io::Result<libc::sigaction> {
    // SAFETY: a null new action changes nothing, so no handler is installed.
    unsafe { exchange(signal, ptr::null()) }
}

/// Install `new` for `signal` and return the action that was there.
///
/// # Safety
///
/// `new.sa_sigaction` must be `SIG_DFL`, `SIG_IGN` or the address of an
/// `extern "C"` function of the form `sa_flags` names: one `c_int` argument,
/// or the three of `SA_SIGINFO`. That function runs on any thread at any
/// instruction, so it may do only async-signal-safe work, and it must stay
/// valid for as long as it is installed. An action returned by [`query`] or by
/// this function meets this as far as its installer did.
pub(super) unsafe fn replace(signal: Signal, new: &libc::sigaction) -> io::Result<libc::sigaction> {
    // SAFETY: `new` is initialized, and the caller answers for its handler.
    unsafe { exchange(signal, ptr::from_ref(new)) }
}

/// `sigaction`: install `new` unless it is null, and return the old action.
///
/// # Safety
///
/// `new` is null or points to an action that meets [`replace`]'s terms.
unsafe fn exchange(signal: Signal, new: *const libc::sigaction) -> io::Result<libc::sigaction> {
    let mut previous = MaybeUninit::<libc::sigaction>::zeroed();
    // SAFETY: the caller answers for `new`; `previous` is writable storage.
    // On success libc has written the old action into it.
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
