//! Whether Bubblewrap can confine a child here: which wrapper, and a trial
//! of it.

#[cfg(target_os = "linux")]
#[expect(
    unsafe_code,
    reason = "dropping to another user between fork and exec needs libc"
)]
mod linux;

use std::path::Path;

#[cfg(any(target_os = "linux", test))]
use super::wrapper::WRAPPER;
use super::wrapper::Wrapper;

/// The wording for a wrapper without descriptor binds.
#[cfg(any(target_os = "linux", test))]
pub(super) const NO_DESCRIPTOR_BIND: &str =
    "does not support the --bind-fd and --ro-bind-fd mounts a plan needs";

/// Why the host's Bubblewrap was not selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortfall {
    /// There is no executable file at [`WRAPPER`](super::WRAPPER).
    Missing,
    /// Its help does not list `--bind-fd` and `--ro-bind-fd`, which mount
    /// an object by its descriptor.
    NoDescriptorBind,
}

/// What a trial of Bubblewrap on this host showed.
///
/// Only [`Probe::Applied`] means a child can be confined. Nothing here is
/// remembered: a package installed afterwards can turn any other answer
/// into that one, so a caller keeps a success and asks again after a
/// failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// A harmless child ran in the namespaces and mounts a plan starts
    /// from.
    Applied {
        /// The wrapper that ran it, and that a plan should name.
        wrapper: Wrapper,
        /// Its version, when it printed one. For a report only.
        version: Option<String>,
    },
    /// No wrapper could be selected: the host's has a shortfall and there
    /// is no usable candidate.
    Unselected {
        /// What is wrong with the host's.
        host: Shortfall,
        /// The whole reason, the candidate's part included.
        detail: String,
    },
    /// A wrapper was selected, and it could not be run or its trial did
    /// not succeed.
    Failed {
        /// The wrapper that was tried.
        wrapper: Wrapper,
        /// What happened.
        detail: String,
    },
    /// Bubblewrap is not used on this operating system.
    NotLinux,
}

impl Probe {
    /// Whether a child can be confined.
    #[must_use]
    pub fn available(&self) -> bool {
        matches!(self, Self::Applied { .. })
    }

    /// The wrapper a plan should name, when a child can be confined.
    #[must_use]
    pub fn wrapper(&self) -> Option<&Wrapper> {
        match self {
            Self::Applied { wrapper, .. } => Some(wrapper),
            Self::Unselected { .. } | Self::Failed { .. } | Self::NotLinux => None,
        }
    }
}

/// Try Bubblewrap now, as this user.
///
/// The host's [`WRAPPER`](super::WRAPPER) is selected whenever its help lists both
/// descriptor-bind options. Only when it is missing or lacks one is
/// `candidate` considered, and only if it passes the check a candidate
/// [`Wrapper`] must pass and lists both itself. The selected wrapper then runs `/bin/true` under
/// [`Plan::host_readonly`](super::Plan::host_readonly)'s start, with an
/// empty environment, a ten-second deadline and capped output: a wrapper
/// that is present is not thereby usable, since a host can refuse the user
/// namespace.
#[must_use]
pub fn probe(candidate: Option<&Path>) -> Probe {
    #[cfg(target_os = "linux")]
    {
        linux::probe(candidate, None)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = candidate;
        Probe::NotLinux
    }
}

/// [`probe`], run as another user: for an installer started through
/// `sudo`, which must report what the account that will run the program
/// can do, not what root can.
///
/// The trial drops every supplementary group, then the group, then the
/// user, in the child and before the wrapper runs, so membership inherited
/// from root cannot make the answer yes. The arguments are `uid` first,
/// then `gid`, both from a source the caller trusts.
#[must_use]
pub fn probe_as(candidate: Option<&Path>, uid: u32, gid: u32) -> Probe {
    #[cfg(target_os = "linux")]
    {
        linux::probe(candidate, Some((uid, gid)))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (candidate, uid, gid);
        Probe::NotLinux
    }
}

/// Which wrapper to try, from what each one's help answered.
///
/// `host` is `None` when there is no executable at the host path, else whether
/// its help lists both options or why it could not be asked. `candidate`
/// is called only when the host's is not selected, and answers the same
/// for the candidate, with `None` when there is none on disk.
#[cfg(any(target_os = "linux", test))]
pub(super) fn select(
    host: Option<Result<bool, String>>,
    candidate: Option<&Path>,
    inspect: impl FnOnce(&Path) -> Option<Result<bool, String>>,
) -> Result<Wrapper, Probe> {
    let (shortfall, problem) = match host {
        Some(Ok(true)) => return Ok(Wrapper::Host),
        Some(Ok(false)) => (
            Shortfall::NoDescriptorBind,
            format!("Bubblewrap at {WRAPPER} {NO_DESCRIPTOR_BIND}"),
        ),
        Some(Err(detail)) => {
            return Err(Probe::Failed {
                wrapper: Wrapper::Host,
                detail,
            });
        }
        None => (
            Shortfall::Missing,
            format!("trusted Bubblewrap is not available at {WRAPPER}"),
        ),
    };
    let unselected = |detail: String| Probe::Unselected {
        host: shortfall,
        detail,
    };
    let Some(path) = candidate else {
        return Err(unselected(format!("{problem}, and no other was offered")));
    };
    let wrapper = Wrapper::Candidate(path.to_path_buf());
    match inspect(path) {
        None => Err(unselected(format!(
            "{problem}, and no other is installed at {}",
            path.display()
        ))),
        Some(Ok(true)) => Ok(wrapper),
        Some(Ok(false)) => Err(unselected(format!(
            "{problem}; Bubblewrap at {} {NO_DESCRIPTOR_BIND}",
            path.display()
        ))),
        Some(Err(detail)) => Err(unselected(format!("{problem}; {detail}"))),
    }
}
