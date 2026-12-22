//! Signal operations for the signal unit and integration test helpers.

use rustix::process::Signal;
use std::io;
use std::mem::MaybeUninit;
use std::ptr;
#[cfg(target_os = "macos")]
use std::sync::{Arc, Condvar, Mutex, PoisonError};
#[cfg(target_os = "macos")]
use std::thread;
use std::time::{Duration, Instant};

use crate::signal::action;

/// Restores the calling thread's signal mask on drop.
pub(crate) struct MaskRestore {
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

#[cfg(target_os = "macos")]
struct ActionRestore {
    signal: Signal,
    previous: Option<libc::sigaction>,
}

#[cfg(target_os = "macos")]
impl Drop for ActionRestore {
    fn drop(&mut self) {
        if let Some(previous) = self.previous {
            // SAFETY: the action libc returned when the fixture replaced it.
            let _ = unsafe { action::replace(self.signal, &previous) };
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy)]
struct CallerThread(libc::pthread_t);

// SAFETY: `pthread_t` is an opaque thread handle passed only to `pthread_kill`
// while the target thread stays alive in `WaitTimer`.
#[cfg(target_os = "macos")]
unsafe impl Send for CallerThread {}

#[cfg(target_os = "macos")]
struct WaitTimer {
    state: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
    wake_only: libc::sigset_t,
    wake_signal: Signal,
    _action: ActionRestore,
    _mask: MaskRestore,
}

#[cfg(target_os = "macos")]
impl WaitTimer {
    fn start(wake_signal: Signal, timeout: Duration) -> io::Result<Self> {
        let mask_restore = block_for_spawn(wake_signal)?;
        let current = action::query(wake_signal)?;
        let previous = if current.sa_sigaction == libc::SIG_IGN {
            let mut default = current;
            default.sa_sigaction = libc::SIG_DFL;
            default.sa_flags = libc::SA_RESTART;
            action::empty_mask(&mut default.sa_mask)?;
            // SAFETY: the action is `SIG_DFL` and runs no handler.
            Some(unsafe { action::replace(wake_signal, &default) }?)
        } else {
            None
        };
        let action_restore = ActionRestore {
            signal: wake_signal,
            previous,
        };
        let wake_only = single_set(wake_signal)?;
        // SAFETY: `pthread_self` has no preconditions and returns this thread's handle.
        let caller = CallerThread(unsafe { libc::pthread_self() });
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let worker_state = Arc::clone(&state);
        let handle = thread::Builder::new()
            .name(String::from("cw-supervise-wait-timer"))
            .spawn(move || {
                let (lock, condvar) = &*worker_state;
                let mut done = lock.lock().unwrap_or_else(PoisonError::into_inner);
                let deadline = Instant::now() + timeout;
                while !*done {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        break;
                    }
                    let (guard, result) = condvar
                        .wait_timeout(done, remaining)
                        .unwrap_or_else(PoisonError::into_inner);
                    done = guard;
                    if result.timed_out() {
                        break;
                    }
                }
                let should_signal = !*done;
                drop(done);
                if should_signal {
                    // SAFETY: `caller.0` is blocked in `sigwait` (or about to enter it) with
                    // `wake_signal` masked, and `WaitTimer::drop` joins this thread first.
                    let _ = unsafe { libc::pthread_kill(caller.0, wake_signal.as_raw()) };
                }
            })?;
        Ok(Self {
            state,
            handle: Some(handle),
            wake_only,
            wake_signal,
            _action: action_restore,
            _mask: mask_restore,
        })
    }
}

#[cfg(target_os = "macos")]
impl Drop for WaitTimer {
    fn drop(&mut self) {
        let (lock, condvar) = &*self.state;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        condvar.notify_all();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        // Drain any `wake_signal` sent to this thread before `_mask` unblocks it.
        let mut pending = MaybeUninit::<libc::sigset_t>::zeroed();
        // SAFETY: `pending` is writable storage for one libc signal set.
        if unsafe { libc::sigpending(pending.as_mut_ptr()) } == 0 {
            // SAFETY: `sigpending` initialized `pending` on success.
            let pending = unsafe { pending.assume_init() };
            // SAFETY: `pending` is initialized and `self.wake_signal` is valid.
            if unsafe { libc::sigismember(ptr::from_ref(&pending), self.wake_signal.as_raw()) } == 1
            {
                let mut drained: libc::c_int = 0;
                // SAFETY: `wake_only` is initialized and `drained` is writable storage.
                let _ = unsafe {
                    libc::sigwait(ptr::from_ref(&self.wake_only), ptr::from_mut(&mut drained))
                };
            }
        }
    }
}

/// Callers pass `SIG_DFL`, `SIG_IGN` or a handler that only stores to an
/// atomic.
pub(crate) fn set(signal: Signal, handler: libc::sighandler_t) -> io::Result<()> {
    let mut new = action::query(signal)?;
    new.sa_sigaction = handler;
    new.sa_flags = libc::SA_RESTART;
    action::empty_mask(&mut new.sa_mask)?;
    add(&mut new.sa_mask, Signal::USR1)?;
    // SAFETY: the handler is one of those this function's callers may pass.
    unsafe { action::replace(signal, &new) }?;
    Ok(())
}

#[allow(dead_code, reason = "used by the signal integration test target")]
pub(crate) fn snapshot(signal: Signal) -> io::Result<(libc::sighandler_t, libc::c_int, bool)> {
    let current = action::query(signal)?;
    // SAFETY: the mask is initialized by sigaction and SIGUSR1 is valid.
    let contains = unsafe { libc::sigismember(ptr::from_ref(&current.sa_mask), libc::SIGUSR1) };
    Ok((current.sa_sigaction, current.sa_flags, contains == 1))
}

#[allow(dead_code, reason = "used by the signal integration test target")]
pub(crate) fn raise(signal: Signal) -> io::Result<()> {
    // SAFETY: this sends a valid signal to the isolated helper's own thread.
    if unsafe { libc::raise(signal.as_raw()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[allow(dead_code, reason = "used by the signal integration test target")]
pub(crate) fn block_term() -> io::Result<()> {
    block(Signal::TERM)
}

pub(crate) fn block(signal: Signal) -> io::Result<()> {
    let _ = change_mask(libc::SIG_BLOCK, signal)?;
    Ok(())
}

#[allow(dead_code, reason = "used by the signal integration test target")]
pub(crate) fn unblock(signal: Signal) -> io::Result<()> {
    let _ = change_mask(libc::SIG_UNBLOCK, signal)?;
    Ok(())
}

pub(crate) fn block_for_spawn(signal: Signal) -> io::Result<MaskRestore> {
    let previous = change_mask(libc::SIG_BLOCK, signal)?;
    Ok(MaskRestore { previous })
}

#[allow(dead_code, reason = "used by the signal integration test target")]
pub(crate) fn is_blocked(signal: Signal) -> io::Result<bool> {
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

pub(crate) fn wait_for(signal: Signal, timeout: Duration) -> io::Result<()> {
    let mask = single_set(signal)?;
    #[cfg(target_os = "linux")]
    {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            // `timespec` gains a private `__pad0` on 32-bit musl time64
            // (`musl32_time64`), so it cannot be built with struct-literal
            // syntax there. Zero it and assign the public fields instead.
            // SAFETY: all-zero bits are a valid `timespec`: `tv_sec` and
            // `tv_nsec` are integer types, and the private padding where
            // present is libc `Padding<T>` over `MaybeUninit<T>`, for which
            // any bit pattern (including zero) is valid.
            let mut spec: libc::timespec =
                unsafe { MaybeUninit::<libc::timespec>::zeroed().assume_init() };
            spec.tv_sec = libc::time_t::try_from(remaining.as_secs()).unwrap_or(libc::time_t::MAX);
            // `subsec_nanos` is below 1_000_000_000, so it fits in
            // both 32-bit and 64-bit `tv_nsec` fields, including x32.
            spec.tv_nsec = remaining.subsec_nanos() as _;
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
            if matches!(error.raw_os_error(), Some(libc::EAGAIN | libc::EINTR)) {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("timed out waiting for {signal:?} within {timeout:?}"),
                ));
            }
            return Err(error);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let wake_signal = if signal == Signal::ALARM {
            Signal::USR2
        } else {
            Signal::ALARM
        };
        let mut wait_set = mask;
        add(&mut wait_set, wake_signal)?;
        let _timer = WaitTimer::start(wake_signal, timeout)?;
        let mut received: libc::c_int = 0;
        // SAFETY: `wait_set` is initialized and `received` is writable storage.
        let error =
            unsafe { libc::sigwait(ptr::from_ref(&wait_set), ptr::from_mut(&mut received)) };
        if error != 0 {
            return Err(io::Error::from_raw_os_error(error));
        }
        if received == signal.as_raw() {
            Ok(())
        } else if received == wake_signal.as_raw() {
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("timed out waiting for {signal:?} within {timeout:?}"),
            ))
        } else {
            Err(io::Error::other(format!(
                "unexpected signal {received} while waiting for {signal:?}"
            )))
        }
    }
}

#[cfg(target_os = "macos")]
#[allow(dead_code, reason = "used by the macOS signal integration test target")]
pub(crate) fn thread_count() -> io::Result<usize> {
    let mut info = MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let Ok(size) = libc::c_int::try_from(size_of::<libc::proc_taskinfo>()) else {
        return Err(io::Error::other("proc_taskinfo size overflow"));
    };
    // SAFETY: `info` is writable storage of `size` bytes for `PROC_PIDTASKINFO`.
    let read = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read <= 0 {
        let error = io::Error::last_os_error();
        return Err(if error.raw_os_error() == Some(0) {
            io::Error::other("proc_pidinfo returned no bytes")
        } else {
            error
        });
    }
    if read != size {
        return Err(io::Error::other(format!(
            "unexpected PROC_PIDTASKINFO size: {read} != {size}"
        )));
    }
    // SAFETY: `proc_pidinfo` initialized `info` on success.
    let info = unsafe { info.assume_init() };
    usize::try_from(info.pti_threadnum).map_err(|_| {
        io::Error::other(format!(
            "negative macOS thread count: {}",
            info.pti_threadnum
        ))
    })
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
    let mut mask = action::query(signal)?.sa_mask;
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
