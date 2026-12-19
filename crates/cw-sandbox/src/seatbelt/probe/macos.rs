//! The trial itself: ask the kernel, then run the wrapper.

use cw_supervise::{Cap, End, Run};
use std::process::Command;
use std::time::Duration;

use super::{Applied, Probe, classify, wrapper};

/// The trial's deadline.
const DEADLINE: Duration = Duration::from_secs(10);

/// The most of each output stream the trial keeps.
const OUTPUT_CAP: usize = 64 * 1024;

pub(super) fn probe() -> Probe {
    if current_process_is_sandboxed() {
        return Probe::Refused(
            "sandbox_check reports this process already runs inside a Seatbelt sandbox".to_owned(),
        );
    }
    let Ok(path) = wrapper() else {
        return classify(None);
    };
    let mut command = Command::new(path);
    command
        .args(["-p", "(version 1) (allow default)", "/usr/bin/true"])
        .env_clear();
    let result = Run::new(command, DEADLINE)
        .stdout(Cap::truncate(OUTPUT_CAP))
        .stderr(Cap::truncate(OUTPUT_CAP))
        .run()
        .map_err(|error| error.to_string())
        .and_then(|outcome| match outcome.end {
            End::Exited(status) => Ok(Applied {
                success: status.success(),
                exit_code: status.code(),
                stderr: String::from_utf8_lossy(&outcome.stderr.bytes).into_owned(),
            }),
            End::TimedOut => Err("the probe's deadline passed".to_owned()),
            End::OutputLimit => Err("the probe wrote more than its output cap".to_owned()),
            End::Interrupted(signal) => Err(format!("the probe was interrupted: {signal:?}")),
        });
    classify(Some(result))
}

/// Whether the kernel reports that this process already runs under
/// Seatbelt. `sandbox_check` with no operation answers that for the
/// calling process, whatever profile it would be given next.
fn current_process_is_sandboxed() -> bool {
    // SAFETY: the declaration matches libsandbox's C ABI: the pid, the
    // operation, the filter type, the variadic tail and the return
    // type.
    unsafe extern "C" {
        fn sandbox_check(
            pid: libc::pid_t,
            operation: *const libc::c_char,
            filter_type: libc::c_int,
            ...
        ) -> libc::c_int;
    }
    // SAFETY: with a null operation `sandbox_check` takes no filter
    // argument and only reads the calling process's sandbox state.
    unsafe { sandbox_check(libc::getpid(), std::ptr::null(), 0) > 0 }
}
