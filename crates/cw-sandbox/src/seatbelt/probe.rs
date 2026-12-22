//! Whether Seatbelt can confine a child here: the trusted wrapper, and a
//! trial of it.

#[cfg(target_os = "macos")]
#[expect(unsafe_code, reason = "sandbox_check is a libsandbox call")]
mod macos;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::error::{Error, Result};

/// The one place `sandbox-exec` is taken from. `PATH` is never read.
pub const WRAPPER: &str = "/usr/bin/sandbox-exec";

/// The exit status of `sandbox-exec` when the kernel refuses its profile.
#[cfg(any(target_os = "macos", test))]
const APPLY_REFUSED_EXIT: i32 = 71;

/// What `sandbox-exec` prints when the kernel refuses its profile.
#[cfg(any(target_os = "macos", test))]
const APPLY_REFUSED_MARK: &str = "sandbox_apply";

/// What a trial of Seatbelt on this host showed.
///
/// Only [`Probe::Applied`] means a child can be confined. A caller that
/// goes on after any other answer does not get a weaker sandbox: it gets a
/// `sandbox-exec` that exits without running its program, or none.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A harmless child ran under a permissive profile.
    Applied,
    /// The kernel will not apply a profile for this process: it already
    /// runs inside a Seatbelt sandbox, or the trial was refused.
    Refused(String),
    /// There is no trusted `sandbox-exec` to run.
    Absent(String),
    /// The trial could not be run or ended some other way.
    Failed(String),
    /// Seatbelt is not used on this operating system.
    NotMacos,
}

impl Probe {
    /// Whether a child can be confined.
    #[must_use]
    pub fn available(&self) -> bool {
        matches!(self, Self::Applied)
    }
}

/// How a trial run of the wrapper ended.
#[cfg(any(target_os = "macos", test))]
pub(super) struct Applied {
    pub(super) success: bool,
    pub(super) exit_code: Option<i32>,
    pub(super) stderr: String,
}

/// The trusted `sandbox-exec`, looked up now.
///
/// # Errors
///
/// [`Error::Wrapper`] when [`WRAPPER`] is not an executable file.
pub(super) fn wrapper() -> Result<PathBuf> {
    let path = Path::new(WRAPPER);
    if is_executable_file(path) {
        Ok(path.to_path_buf())
    } else {
        Err(Error::Wrapper {
            program: "sandbox-exec",
            tried: WRAPPER.to_owned(),
        })
    }
}

/// Try Seatbelt now.
///
/// The kernel is first asked whether this process is already sandboxed. A
/// permissive profile applies inside another permissive one, so the trial
/// alone would answer yes for a process whose real profile could never be
/// applied. Only then is `/usr/bin/true` run under `(allow default)`
/// through the trusted wrapper, with a ten-second deadline and its output
/// capped. Exit 71 with `sandbox_apply` in its error output is a refusal;
/// any other failure is [`Probe::Failed`].
#[must_use]
pub fn probe() -> Probe {
    #[cfg(target_os = "macos")]
    {
        macos::probe()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Probe::NotMacos
    }
}

/// [`probe`], asked once for this process and remembered.
///
/// Every answer is remembered, a refusal or a failure as much as a success:
/// a caller that wants to ask again calls [`probe`].
pub fn probe_once() -> &'static Probe {
    static PROBE: OnceLock<Probe> = OnceLock::new();
    PROBE.get_or_init(probe)
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn classify(result: Option<std::result::Result<Applied, String>>) -> Probe {
    match result {
        None => Probe::Absent(format!(
            "trusted sandbox-exec is not available at {WRAPPER}"
        )),
        Some(Err(reason)) => Probe::Failed(reason),
        Some(Ok(Applied { success: true, .. })) => Probe::Applied,
        Some(Ok(Applied {
            exit_code, stderr, ..
        })) => {
            let reason = format!(
                "permissive profile exited with {exit_code:?}: {}",
                stderr.trim()
            );
            // Narrow STD-02@16 §R10 waiver recorded in canon.toml and
            // docs/design/process-sandbox/4_decisions.md: exit 71 is EX_OSERR,
            // so `sandbox_apply` in stderr distinguishes a refusal from other
            // exit-71 failures.
            if exit_code == Some(APPLY_REFUSED_EXIT) && stderr.contains(APPLY_REFUSED_MARK) {
                Probe::Refused(reason)
            } else {
                Probe::Failed(reason)
            }
        }
    }
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}
