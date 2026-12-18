//! Signal operations only for the isolated integration-test helper.

use rustix::process::Signal;
use std::io;
use std::mem::MaybeUninit;
use std::ptr;
use std::time::Duration;
#[cfg(target_os = "linux")]
use std::time::Instant;

use crate::action;

/// Restores the calling thread's signal mask on drop.
pub(super) struct MaskRestore {
    previous: libc::sigset_t,
}

impl Drop for MaskRestore {
    fn drop(&mut self) {
        // SAFETY: `self.previous` was captured from `pthread_sigmask`.
        let _ = unsafe {
            libc::pthread_sigmask(
                libc::SIG_SETMASK,
                ptr::from_ref(&self.previous),
                ptr::null_mut(),
            )
        };
    }
}

pub(super) fn set(signal: Signal, handler: libc::sighandler_t) -> io::Result<()> {
    let mut new = action::change(signal, None)?;
    new.sa_sigaction = handler;
    new.sa_flags = libc::SA_RESTART;
    action::empty_mask(&mut new.sa_mask)?;
    add(&mut new.sa_mask, Signal::USR1)?;
    action::change(signal, Some(&new))?;
    Ok(())
}

pub(super) fn snapshot(signal: Signal) -> io::Result<(libc::sighandler_t, libc::c_int, bool)> {
    let current = action::change(signal, None)?;
    // SAFETY: the mask is initialized by sigaction and SIGUSR1 is valid.
    let contains = unsafe { libc::sigismember(ptr::from_ref(&current.sa_mask), libc::SIGUSR1) };
    Ok((current.sa_sigaction, current.sa_flags, contains == 1))
}

pub(super) fn raise(signal: Signal) -> io::Result<()> {
    // SAFETY: this sends a valid signal to the isolated helper's own thread.
    if unsafe { libc::raise(signal.as_raw()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn block_term() -> io::Result<()> {
    block(Signal::TERM)
}

pub(super) fn block(signal: Signal) -> io::Result<()> {
    let _ = change_mask(libc::SIG_BLOCK, signal)?;
    Ok(())
}

pub(super) fn unblock(signal: Signal) -> io::Result<()> {
    let _ = change_mask(libc::SIG_UNBLOCK, signal)?;
    Ok(())
}

pub(super) fn block_for_spawn(signal: Signal) -> io::Result<MaskRestore> {
    let previous = change_mask(libc::SIG_BLOCK, signal)?;
    Ok(MaskRestore { previous })
}

pub(super) fn is_blocked(signal: Signal) -> io::Result<bool> {
    let mut current = MaybeUninit::<libc::sigset_t>::zeroed();
    // SAFETY: `current` is writable storage for one libc signal set.
    let error =
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, ptr::null(), current.as_mut_ptr()) };
    if error != 0 {
        return Err(io::Error::from_raw_os_error(error));
    }
    // SAFETY: `pthread_sigmask` initialized `current` on success.
    let current = unsafe { current.assume_init() };
    // SAFETY: `current` is initialized and `signal` is valid.
    Ok(unsafe { libc::sigismember(ptr::from_ref(&current), signal.as_raw()) } == 1)
}

pub(super) fn wait_for(signal: Signal, timeout: Duration) -> io::Result<()> {
    let mask = single_set(signal)?;
    #[cfg(target_os = "linux")]
    {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let spec = libc::timespec {
                tv_sec: libc::time_t::try_from(remaining.as_secs()).unwrap_or(libc::time_t::MAX),
                // `subsec_nanos` is below 1_000_000_000, so it fits in
                // `c_long` even where `c_long` is 32 bits (i686 GNU/Linux).
                tv_nsec: remaining.subsec_nanos() as libc::c_long,
            };
            // SAFETY: `mask` and `spec` are initialized for this call; info is null.
            let received = unsafe {
                libc::sigtimedwait(ptr::from_ref(&mask), ptr::null_mut(), ptr::from_ref(&spec))
            };
            if received == signal.as_raw() {
                return Ok(());
            }
            if received >= 0 {
                return Err(io::Error::other(format!(
                    "unexpected signal {received} while waiting for {signal:?}"
                )));
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::EINTR) && Instant::now() < deadline {
                continue;
            }
            return Err(error);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = timeout;
        let mut received: libc::c_int = 0;
        // SAFETY: `mask` is initialized and `received` is writable storage.
        let error = unsafe { libc::sigwait(ptr::from_ref(&mask), ptr::from_mut(&mut received)) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        if received == signal.as_raw() {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "unexpected signal {received} while waiting for {signal:?}"
            )))
        }
    }
}

fn change_mask(how: libc::c_int, signal: Signal) -> io::Result<libc::sigset_t> {
    let mask = single_set(signal)?;
    let mut previous = MaybeUninit::<libc::sigset_t>::zeroed();
    // SAFETY: `mask` is initialized and `previous` is writable storage for a sigset_t.
    let error = unsafe { libc::pthread_sigmask(how, ptr::from_ref(&mask), previous.as_mut_ptr()) };
    if error == 0 {
        // SAFETY: `pthread_sigmask` initialized `previous` on success.
        Ok(unsafe { previous.assume_init() })
    } else {
        Err(io::Error::from_raw_os_error(error))
    }
}

fn single_set(signal: Signal) -> io::Result<libc::sigset_t> {
    let mut mask = action::change(signal, None)?.sa_mask;
    action::empty_mask(&mut mask)?;
    add(&mut mask, signal)?;
    Ok(mask)
}

fn add(mask: &mut libc::sigset_t, signal: Signal) -> io::Result<()> {
    // SAFETY: mask points to an initialized signal set and signal is valid.
    if unsafe { libc::sigaddset(ptr::from_mut(mask), signal.as_raw()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
