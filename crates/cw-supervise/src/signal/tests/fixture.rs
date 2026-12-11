//! Signal operations only for the isolated integration-test helper.

use rustix::process::Signal;
use std::io;
use std::ptr;

use crate::action;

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
    let mut mask = action::change(Signal::TERM, None)?.sa_mask;
    action::empty_mask(&mut mask)?;
    add(&mut mask, Signal::TERM)?;
    // SAFETY: mask is an initialized signal set and no old mask is requested.
    let error =
        unsafe { libc::pthread_sigmask(libc::SIG_BLOCK, ptr::from_ref(&mask), ptr::null_mut()) };
    if error == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(error))
    }
}

fn add(mask: &mut libc::sigset_t, signal: Signal) -> io::Result<()> {
    // SAFETY: mask points to an initialized signal set and signal is valid.
    if unsafe { libc::sigaddset(ptr::from_mut(mask), signal.as_raw()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
