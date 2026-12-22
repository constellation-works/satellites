//! The libc boundary for blocking signals across worker thread creation.

use std::io;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::ptr;

/// Restores the calling thread's signal mask on drop.
///
/// Blocking every blockable signal across `thread::Builder::spawn` ensures
/// a process-lifetime worker inherits the full mask at creation with no
/// window where process-directed signals can be delivered to it.
pub(crate) struct MaskGuard {
    previous: libc::sigset_t,
    /// A mask is a thread's own, so the guard must drop where it was made.
    _this_thread: PhantomData<*mut ()>,
}

impl MaskGuard {
    /// Block every blockable signal on this thread until the guard drops.
    pub(crate) fn block_all() -> io::Result<Self> {
        let full = full_mask()?;
        let mut previous = MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: `full` is an initialized signal set, and `previous` points
        // to writable storage for one libc signal set filled on success.
        let error = unsafe {
            libc::pthread_sigmask(libc::SIG_BLOCK, ptr::from_ref(&full), previous.as_mut_ptr())
        };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        // SAFETY: `pthread_sigmask` initialized `previous` on success.
        let previous = unsafe { previous.assume_init() };
        Ok(Self {
            previous,
            _this_thread: PhantomData,
        })
    }
}

impl Drop for MaskGuard {
    fn drop(&mut self) {
        // SAFETY: `self.previous` was initialized by `pthread_sigmask` and
        // no output set is requested.
        let _ = unsafe {
            libc::pthread_sigmask(
                libc::SIG_SETMASK,
                ptr::from_ref(&self.previous),
                ptr::null_mut(),
            )
        };
    }
}

fn full_mask() -> io::Result<libc::sigset_t> {
    let mut mask = MaybeUninit::<libc::sigset_t>::zeroed();
    // SAFETY: `mask` points to writable storage for one libc signal set;
    // `sigfillset` initializes it on success.
    unsafe {
        if libc::sigfillset(mask.as_mut_ptr()) == 0 {
            Ok(mask.assume_init())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}
