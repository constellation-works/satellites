//! The Landlock syscall layer: build a ruleset, then restrict a child to it.
//!
//! `libc` has no wrappers for the three Landlock syscalls, so they are issued
//! through `syscall(2)` with the ABI's own structures. Everything here is
//! Linux-only.

use std::ffi::CString;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use super::abi::{NETWORK_ABI, Scope, unsupported};
use super::grant::{Grant, PathGrant};
use crate::error::{Error, Result, Right, absolute};
use crate::fd::{self, Inherited};

const ACCESS_FS_EXECUTE: u64 = 1 << 0;

const ACCESS_FS_WRITE_FILE: u64 = 1 << 1;

const ACCESS_FS_READ_FILE: u64 = 1 << 2;

const ACCESS_FS_READ_DIR: u64 = 1 << 3;

const ACCESS_FS_REMOVE_DIR: u64 = 1 << 4;

const ACCESS_FS_REMOVE_FILE: u64 = 1 << 5;

const ACCESS_FS_MAKE_CHAR: u64 = 1 << 6;

const ACCESS_FS_MAKE_DIR: u64 = 1 << 7;

const ACCESS_FS_MAKE_REG: u64 = 1 << 8;

const ACCESS_FS_MAKE_SOCK: u64 = 1 << 9;

const ACCESS_FS_MAKE_FIFO: u64 = 1 << 10;

const ACCESS_FS_MAKE_BLOCK: u64 = 1 << 11;

const ACCESS_FS_MAKE_SYM: u64 = 1 << 12;

/// Moving or linking a file into a different directory. Landlock refuses a
/// reparent that would give the file more access at its destination, which is
/// what keeps a denied file from being relocated into a readable directory.
const ACCESS_FS_REFER: u64 = 1 << 13;

/// ABI 3: `truncate(2)` and `O_TRUNC` on an already-granted file.
const ACCESS_FS_TRUNCATE: u64 = 1 << 14;

const HANDLED_FS_ACCESS: u64 =
    ACCESS_FS_EXECUTE | ACCESS_FS_READ_FILE | ACCESS_FS_READ_DIR | ACCESS_FS_REFER;

/// Every write-side right a write-confining ruleset takes over from the
/// kernel's default allow. Such a scope requires ABI 3, so `TRUNCATE` is
/// always part of this set.
const HANDLED_FS_WRITE_ACCESS: u64 = ACCESS_FS_WRITE_FILE
    | ACCESS_FS_REMOVE_DIR
    | ACCESS_FS_REMOVE_FILE
    | ACCESS_FS_MAKE_CHAR
    | ACCESS_FS_MAKE_DIR
    | ACCESS_FS_MAKE_REG
    | ACCESS_FS_MAKE_SOCK
    | ACCESS_FS_MAKE_FIFO
    | ACCESS_FS_MAKE_BLOCK
    | ACCESS_FS_MAKE_SYM
    | ACCESS_FS_TRUNCATE;

/// ABI 4: TCP bind and connect. Handling both with no port rule refuses every
/// TCP endpoint.
const ACCESS_NET_BIND_TCP: u64 = 1 << 0;

const ACCESS_NET_CONNECT_TCP: u64 = 1 << 1;

const LANDLOCK_CREATE_RULESET_VERSION: u32 = 1 << 0;

const LANDLOCK_RULE_PATH_BENEATH: libc::c_long = 1;

const LANDLOCK_RULE_NET_PORT: libc::c_long = 2;

/// `struct landlock_ruleset_attr` as of ABI 4. A kernel that predates the
/// network field accepts the longer struct as long as the extra bytes are
/// zero, so one layout serves every ABI this module runs on.
#[repr(C)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
}

/// `struct landlock_net_port_attr` (ABI 4).
#[repr(C, packed)]
struct NetPortAttr {
    allowed_access: u64,
    port: u64,
}

/// `struct landlock_path_beneath_attr`.
#[repr(C, packed)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// A Landlock ruleset built in the parent, ready to confine one child.
///
/// The ruleset is close-on-exec and stays in the parent; the child applies
/// it between `fork` and `exec`, so the confined process and everything it
/// later spawns inherit it.
#[derive(Debug)]
pub struct Ruleset {
    fd: OwnedFd,
    /// The filesystem rights this ruleset takes over; a rule may only grant a
    /// subset of them.
    handled_fs: u64,
    inherited: Vec<Inherited>,
    vanished: Vec<PathBuf>,
}

impl Ruleset {
    /// Build a ruleset that handles `scope` and carries `grants`.
    ///
    /// # Errors
    ///
    /// [`Error::Unsupported`] when the kernel cannot hold `scope`,
    /// [`Error::Relative`] for a grant whose path is relative, [`Error::Io`]
    /// when a grant's path cannot be opened (a grant with
    /// [`PathGrant::allow_vanished`] whose path is gone is skipped instead;
    /// see [`Self::vanished`]), [`Error::Nul`] for a path with a NUL byte,
    /// and [`Error::Kernel`] or [`Error::AddRule`] when a Landlock call
    /// fails.
    pub fn new(grants: &[PathGrant], scope: Scope) -> Result<Self> {
        let mut ruleset = Self::create(scope, abi_version())?;
        for grant in grants {
            ruleset.add_path(grant)?;
        }
        Ok(ruleset)
    }

    fn create(scope: Scope, abi: i64) -> Result<Self> {
        let scope = scope.require(abi)?;
        let mut handled_fs = HANDLED_FS_ACCESS;
        if scope.confine_writes {
            handled_fs |= HANDLED_FS_WRITE_ACCESS;
        }
        let handled_access_net = if scope.deny_tcp {
            ACCESS_NET_BIND_TCP | ACCESS_NET_CONNECT_TCP
        } else {
            0
        };
        let fd = create_ruleset(&RulesetAttr {
            handled_access_fs: handled_fs,
            handled_access_net,
        })?;
        Ok(Self {
            fd,
            handled_fs,
            inherited: Vec::new(),
            vanished: Vec::new(),
        })
    }

    /// The enumerated grants that were skipped because their path had
    /// vanished before the ruleset opened it. A skipped grant grants
    /// nothing, so confinement is unchanged.
    #[must_use]
    pub fn vanished(&self) -> &[PathBuf] {
        &self.vanished
    }

    fn add_path(&mut self, grant: &PathGrant) -> Result<()> {
        absolute("landlock grant", &grant.path)?;
        let path =
            CString::new(grant.path.as_os_str().as_bytes()).map_err(|_error| Error::Nul {
                path: grant.path.clone(),
            })?;
        // SAFETY: `path` is a NUL-terminated absolute path. `O_PATH` opens a
        // descriptor that names the inode without granting access to it.
        let parent_fd = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if parent_fd < 0 {
            let error = io::Error::last_os_error();
            // A grant found by walking a shared directory may be removed
            // between that walk and this open. Skipping it grants nothing, so
            // confinement is unchanged. A grant the caller names itself never
            // carries `allow_vanished` and is refused here instead.
            if grant.allow_vanished && error.kind() == io::ErrorKind::NotFound {
                self.vanished.push(grant.path.clone());
                return Ok(());
            }
            return Err(Error::io("open landlock grant", &grant.path, error));
        }
        let rule = PathBeneathAttr {
            allowed_access: access_bits(grant.grant) & self.handled_fs,
            parent_fd,
        };
        // SAFETY: `rule` holds the live `O_PATH` descriptor opened above and an
        // access mask that is a subset of the handled set.
        let added = unsafe {
            libc::syscall(
                libc::SYS_landlock_add_rule,
                libc::c_long::from(self.fd.as_raw_fd()),
                LANDLOCK_RULE_PATH_BENEATH,
                std::ptr::addr_of!(rule),
                0u32,
            )
        };
        // Read errno before `close`, which overwrites it when it fails.
        let add_error = io::Error::last_os_error();
        // SAFETY: `parent_fd` is the descriptor opened in this function and is
        // no longer referenced by the kernel after `landlock_add_rule` returns.
        unsafe { libc::close(parent_fd) };
        if added != 0 {
            return Err(Error::AddRule {
                path: grant.path.clone(),
                source: add_error,
            });
        }
        Ok(())
    }

    /// Hand the child `fds` at their fixed numbers as well. They are mapped
    /// between `fork` and `exec`, before the ruleset is applied. The
    /// command holds their sources open until it is dropped.
    #[must_use]
    pub fn inherit(mut self, fds: &[Inherited]) -> Self {
        self.inherited.extend_from_slice(fds);
        self
    }

    /// Confine `command`'s child, and everything it later spawns, to this
    /// ruleset.
    ///
    /// The returned [`Guard`] must stay alive until the child has been
    /// spawned.
    ///
    /// # Errors
    ///
    /// [`Error::Kernel`] when the ruleset cannot be moved clear of the
    /// inherited descriptors.
    pub fn confine(self, command: &mut Command) -> Result<Guard> {
        // The child remaps every inherited target with `dup2` before this
        // ruleset is applied, so a ruleset sitting on one of those numbers is
        // replaced by the inherited descriptor and `landlock_restrict_self`
        // refuses it with `EBADFD`. The number is not arbitrary: freeing a
        // target leaves a hole, and a ruleset opened afterwards drops
        // straight into it. Moving the ruleset above every target settles it
        // before either hook exists.
        let ruleset = fd::clear_of(self.fd, &self.inherited)?;
        // Before the ruleset, so an inherited descriptor is in place whatever
        // the restriction does. `dup2` is not a filesystem access, so the
        // order is a readability choice and not a requirement.
        fd::attach(command, &self.inherited);
        restrict_child(command, ruleset.as_raw_fd());
        Ok(Guard { _ruleset: ruleset })
    }
}

/// What must stay open until a confined child has been spawned: the ruleset
/// the child applies between `fork` and `exec`.
///
/// Dropping it before the spawn makes the spawn fail, or, when another
/// descriptor has taken the number in between, apply nothing the caller
/// built. Dropping it early is the one misuse the type cannot prevent.
#[derive(Debug)]
#[must_use = "the ruleset must stay open until the child has been spawned"]
pub struct Guard {
    _ruleset: OwnedFd,
}

/// Confine `command`'s child, and everything it later spawns, to outbound
/// TCP `connect` to `port`: the ruleset handles TCP bind and connect and
/// grants only that one connect.
///
/// It handles no filesystem right, which is what lets it sit under another
/// launcher that mounts filesystems: a domain without filesystem rights does
/// not refuse those mounts.
///
/// The returned [`Guard`] must stay alive until the child has been spawned.
///
/// Call this before [`crate::fd::attach`] on the same command. The ruleset
/// takes a free descriptor number, which may be one of the targets: called
/// first, the child is restricted before that number is mapped; called
/// after, the mapping replaces the ruleset and the launch fails.
///
/// # Errors
///
/// [`Error::Unsupported`] below [`NETWORK_ABI`], and [`Error::Kernel`] when
/// a Landlock call fails.
pub fn tcp_connect_only(command: &mut Command, port: u16) -> Result<Guard> {
    let abi = abi_version();
    if abi < NETWORK_ABI {
        return Err(unsupported(Right::Tcp, NETWORK_ABI, abi));
    }
    let ruleset = create_ruleset(&RulesetAttr {
        handled_access_fs: 0,
        handled_access_net: ACCESS_NET_BIND_TCP | ACCESS_NET_CONNECT_TCP,
    })?;
    let rule = NetPortAttr {
        allowed_access: ACCESS_NET_CONNECT_TCP,
        port: u64::from(port),
    };
    // SAFETY: `rule` is a well-formed `landlock_net_port_attr` whose access
    // mask is a subset of the handled set.
    let added = unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            libc::c_long::from(ruleset.as_raw_fd()),
            LANDLOCK_RULE_NET_PORT,
            std::ptr::addr_of!(rule),
            0u32,
        )
    };
    if added != 0 {
        return Err(Error::Kernel {
            action: "add the Landlock rule for the TCP port (landlock_add_rule)",
            source: io::Error::last_os_error(),
        });
    }
    restrict_child(command, ruleset.as_raw_fd());
    Ok(Guard { _ruleset: ruleset })
}

/// Ask the kernel which Landlock ABI it implements. A negative result means
/// Landlock is absent or disabled.
pub(super) fn abi_version() -> i64 {
    // SAFETY: the version probe is defined as a null attribute pointer and a
    // zero size; it reads nothing from user space.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<RulesetAttr>(),
            0usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    #[allow(
        clippy::useless_conversion,
        reason = "c_long is 32 bits wide on a 32-bit target, where this conversion widens it"
    )]
    i64::from(version)
}

/// Create a ruleset descriptor, close-on-exec.
fn create_ruleset(attr: &RulesetAttr) -> Result<OwnedFd> {
    // SAFETY: `attr` is a well-formed `landlock_ruleset_attr` and its size
    // is passed alongside it.
    let created = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::from_ref(attr),
            size_of::<RulesetAttr>(),
            0u32,
        )
    };
    if created < 0 {
        return Err(Error::Kernel {
            action: "create a Landlock ruleset (landlock_create_ruleset)",
            source: io::Error::last_os_error(),
        });
    }
    let raw = RawFd::try_from(created).map_err(|_error| Error::Kernel {
        action: "create a Landlock ruleset (landlock_create_ruleset)",
        source: io::Error::from(io::ErrorKind::InvalidData),
    })?;
    // SAFETY: `raw` is a freshly created ruleset descriptor this scope owns.
    let ruleset = unsafe { OwnedFd::from_raw_fd(raw) };
    set_cloexec(ruleset.as_raw_fd())?;
    Ok(ruleset)
}

/// Apply the ruleset in the child, between `fork` and `exec`, so the confined
/// process and every descendant it later spawns inherit it.
fn restrict_child(command: &mut Command, ruleset_fd: RawFd) {
    // SAFETY: the closure runs in the forked child before exec and issues only
    // async-signal-safe syscalls on the inherited ruleset descriptor.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::syscall(
                libc::SYS_landlock_restrict_self,
                libc::c_long::from(ruleset_fd),
                0u32,
            ) != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// `REFER` is only meaningful on a directory, so a file grant omits it along
/// with `READ_DIR`. The write bits are masked to the handled set by the
/// caller, so a read-only ruleset never asks the kernel for a right it did
/// not take over.
fn access_bits(grant: Grant) -> u64 {
    match grant {
        Grant::ReadTree => {
            ACCESS_FS_EXECUTE | ACCESS_FS_READ_FILE | ACCESS_FS_READ_DIR | ACCESS_FS_REFER
        }
        Grant::ListOnly => ACCESS_FS_READ_DIR | ACCESS_FS_REFER,
        Grant::ReadFile => ACCESS_FS_EXECUTE | ACCESS_FS_READ_FILE,
        Grant::WriteTree => {
            ACCESS_FS_EXECUTE
                | ACCESS_FS_READ_FILE
                | ACCESS_FS_READ_DIR
                | ACCESS_FS_REFER
                | HANDLED_FS_WRITE_ACCESS
        }
        Grant::WriteFile => ACCESS_FS_READ_FILE | ACCESS_FS_WRITE_FILE | ACCESS_FS_TRUNCATE,
        // No read bit: a write root above a read deny must not make that
        // subtree readable. `REFER` stays so a rename into a readable
        // directory is still refused as an upgrade.
        Grant::WriteOnlyTree => ACCESS_FS_REFER | HANDLED_FS_WRITE_ACCESS,
        Grant::WriteOnlyFile => ACCESS_FS_WRITE_FILE | ACCESS_FS_TRUNCATE,
    }
}

fn set_cloexec(fd: RawFd) -> Result<()> {
    // SAFETY: `fd` is an open descriptor owned by the caller.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    // SAFETY: as above; only the close-on-exec flag is added.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC) } < 0 {
        return Err(Error::Kernel {
            action: "set close-on-exec on the Landlock ruleset",
            source: io::Error::last_os_error(),
        });
    }
    Ok(())
}
