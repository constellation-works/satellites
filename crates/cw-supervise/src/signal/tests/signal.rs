//! Unit checks for the private signal test wait helper.

#![expect(
    clippy::disallowed_methods,
    reason = "the unit test launches the isolated signal helper process with a clean environment"
)]

use rustix::process::Signal;
use std::env;
use std::io;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use super::fixture;

const CASE: &str = "CW_SUPERVISE_SIGNAL_UNIT_TEST";

const WAIT: Duration = Duration::from_secs(5);

const DEADLINE: Duration = Duration::from_secs(20);

/// Runs the signal-wait fixture in its own process so mask and disposition
/// changes cannot leak into other unit tests.
struct Helper {
    child: Child,
}

impl Helper {
    fn start_with_blocked(case: &str, root: &Path, signal: Signal) -> io::Result<Self> {
        let _restore = fixture::block_for_spawn(signal)?;
        Command::new(env::current_exe()?)
            .args([
                "--exact",
                "signal::tests::signal::signal_helper",
                "--ignored",
                "--nocapture",
            ])
            .env_clear()
            .env("HOME", root)
            .env(CASE, case)
            .current_dir(root)
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .map(|child| Self { child })
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        poll_for(DEADLINE, || self.child.try_wait())
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = poll_for(WAIT, || self.child.try_wait());
        }
    }
}

#[test]
fn wait_for_reports_timeout_diagnostic_when_expected_signal_is_missing() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut helper = Helper::start_with_blocked("missing_signal", root.path(), Signal::USR1)?;
    let status = helper.wait()?;
    assert!(
        status.success(),
        "helper failed in missing_signal: {status}"
    );
    Ok(())
}

/// Entry point launched by Helper::start_with_blocked with its own signal mask.
#[test]
#[ignore = "entry point for the isolated signal unit-test helper"]
fn signal_helper() -> io::Result<()> {
    let Ok(case) = env::var(CASE) else {
        return Ok(());
    };
    match case.as_str() {
        "missing_signal" => missing_signal(),
        case => Err(io::Error::other(format!(
            "unknown signal unit fixture: {case}"
        ))),
    }
}

fn missing_signal() -> io::Result<()> {
    fixture::set(Signal::USR1, libc::SIG_DFL)?;
    fixture::block(Signal::USR1)?;
    let started = Instant::now();
    let Err(error) = fixture::wait_for(Signal::USR1, Duration::from_millis(50)) else {
        return Err(io::Error::other(
            "wait_for succeeded without a pending signal",
        ));
    };
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    assert!(
        error.to_string().contains("USR1"),
        "missing signal name in diagnostic: {error}"
    );
    assert!(
        started.elapsed() < WAIT,
        "wait_for exceeded its short deadline: {:?}",
        started.elapsed()
    );
    Ok(())
}

fn poll_for<T>(
    duration: Duration,
    mut probe: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<T> {
    let until = Instant::now() + duration;
    loop {
        if let Some(value) = probe()? {
            return Ok(value);
        }
        if Instant::now() >= until {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "signal unit fixture wait",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_signal_mask_guard_stays_on_its_thread() {
    // Each type has one `check` unless it is `Send`, and then the call below
    // is ambiguous and does not compile.
    trait StaysPut<A> {
        fn check() {}
    }
    impl<T: ?Sized> StaysPut<()> for T {}
    impl<T: ?Sized + Send> StaysPut<u8> for T {}

    <crate::signal::MaskGuard as StaysPut<_>>::check();
}
