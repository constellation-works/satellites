//! Landlock ABI requirements, the kernel query, and the rights a ruleset takes over.

use crate::error::{Error, Result, Right};

/// Lowest Landlock ABI this crate builds a ruleset on.
///
/// ABI 2 (Linux 5.19) is the first with `LANDLOCK_ACCESS_FS_REFER`. Below it
/// a confined child could relocate a denied file into a readable directory,
/// so an older kernel is reported as unavailable instead of being used with
/// a known hole.
pub const MINIMUM_ABI: i64 = 2;

/// First Landlock ABI that can confine `truncate(2)` and `O_TRUNC`. A
/// write-confining ruleset must handle that right even when it grants no
/// writable path, or a child could truncate files outside its write roots.
pub const WRITE_ABI: i64 = 3;

/// First Landlock ABI (Linux 6.7) that can refuse TCP bind and connect.
pub const NETWORK_ABI: i64 = 4;

/// Which rights a ruleset takes over beyond the read rights every ruleset
/// handles. A right not taken over is left as it is without a sandbox, so
/// there is no default: the caller states both.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    /// Handle every write-side right, so a path without a write grant is
    /// read-only to the child. Without it the child writes wherever its
    /// user may, and `Ruleset::new` refuses a write grant.
    pub confine_writes: bool,
    /// Handle TCP bind and connect with no rule, refusing every endpoint.
    pub deny_tcp: bool,
}

impl Scope {
    /// Check that a kernel at `abi` can hold this scope, and return it.
    ///
    /// Call this before compiling grants: compiling can create a missing
    /// write root, and nothing should be created for a ruleset the kernel
    /// cannot enforce.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] when `abi` is below [`MINIMUM_ABI`], or below
    /// the ABI a requested right needs.
    pub fn require(self, abi: i64) -> Result<Self> {
        if abi < MINIMUM_ABI {
            return Err(unsupported(Right::Ruleset, MINIMUM_ABI, abi));
        }
        if self.confine_writes && abi < WRITE_ABI {
            return Err(unsupported(Right::Write, WRITE_ABI, abi));
        }
        if self.deny_tcp && abi < NETWORK_ABI {
            return Err(unsupported(Right::Tcp, NETWORK_ABI, abi));
        }
        Ok(self)
    }
}

/// What the running kernel answered when asked for its Landlock ABI.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Probe {
    /// Whether the ABI is at least [`MINIMUM_ABI`].
    pub available: bool,
    /// The ABI, or a negative number when the kernel has no Landlock.
    pub abi: i64,
    /// One sentence a caller can show: the ABI, or why there is none.
    pub detail: String,
}

/// The Landlock ABI the running kernel implements. Negative when Landlock is
/// absent or disabled, and on every system that is not Linux.
///
/// This asks for a number and applies nothing, so a ruleset can still be
/// refused when it is built.
#[must_use]
pub fn abi() -> i64 {
    #[cfg(target_os = "linux")]
    {
        super::ruleset::abi_version()
    }
    #[cfg(not(target_os = "linux"))]
    {
        -1
    }
}

/// Ask the running kernel which Landlock ABI it supports.
#[must_use]
pub fn probe() -> Probe {
    let abi = abi();
    if abi >= MINIMUM_ABI {
        Probe {
            available: true,
            abi,
            detail: format!("Landlock ABI {abi}"),
        }
    } else {
        Probe {
            available: false,
            abi,
            detail: unavailable_detail(abi),
        }
    }
}

pub(super) fn unsupported(right: Right, required: i64, abi: i64) -> Error {
    Error::Unsupported {
        right,
        required,
        abi,
    }
}

#[cfg(target_os = "linux")]
fn unavailable_detail(abi: i64) -> String {
    if abi >= 1 {
        format!("this kernel supports only Landlock ABI {abi}")
    } else {
        format!(
            "landlock_create_ruleset version probe failed: {}",
            std::io::Error::last_os_error()
        )
    }
}

#[cfg(not(target_os = "linux"))]
fn unavailable_detail(_abi: i64) -> String {
    format!(
        "Landlock is a Linux facility and {} is not Linux",
        std::env::consts::OS
    )
}
