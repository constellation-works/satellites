//! Mounting an object that is already open.
//!
//! A path can be replaced between the moment it is checked and the moment
//! Bubblewrap mounts it. A descriptor names the object that was checked.
//! Bubblewrap takes it as a number, so each source stays open in the parent
//! and reaches the child at the number its argument names.

use std::ffi::CString;
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use crate::error::{Error, Result};

/// An open object a plan mounts. It is shared and stays open for as long as
/// a plan or a command holds it.
pub type Source = Arc<dyn AsFd + Send + Sync>;

/// An object the caller validated and opened, to be mounted writable at
/// `destination`.
#[derive(Clone)]
pub struct Authority {
    /// Where the plan binds the object.
    pub destination: PathBuf,
    /// The open object. The handle itself is shared. Where the plan binds
    /// the path more than once, each further mount gets an `O_PATH`
    /// descriptor of the same object, and closing that one releases no
    /// record lock this process holds on it.
    pub source: Source,
}

impl fmt::Debug for Authority {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Authority")
            .field("destination", &self.destination)
            .field("source", &self.source.as_fd())
            .finish()
    }
}

/// What ties a writable destination in a plan to the object mounted there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Evidence {
    /// Where the object is mounted.
    pub destination: PathBuf,
    /// The descriptor the plan's argument names.
    pub source_fd: i32,
    /// The object's device.
    pub device: u64,
    /// The object's inode.
    pub inode: u64,
}

/// Accept `source` as a mount source. A descriptor below 3 is one of the
/// child's standard streams there and cannot also name a mount.
pub(super) fn prepare(source: Source) -> Result<Source> {
    let fd = source.as_fd().as_raw_fd();
    if fd >= 3 {
        return Ok(source);
    }
    Err(Error::Descriptor { fd })
}

/// Another descriptor for the object `source` has open, at 3 or above. On
/// Linux it is opened with `O_PATH`, so closing it releases no record lock
/// this process holds on the object. Elsewhere, where no plan launches, it
/// is a duplicate.
pub(super) fn another(source: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    #[cfg(target_os = "linux")]
    {
        let held = format!("/proc/self/fd/{}", source.as_raw_fd());
        let opened = open(Path::new(&held), libc::O_PATH, 0)?;
        if opened.as_raw_fd() >= 3 {
            return Ok(opened);
        }
        // A duplicate of an `O_PATH` descriptor is one too, and std takes a
        // number above the standard streams for it.
        opened.try_clone()
    }
    #[cfg(not(target_os = "linux"))]
    {
        source.try_clone_to_owned()
    }
}

/// Keep each of `sources` open across `exec`, at the number it has.
///
/// The hook owns the handles, so they stay open for as long as the command
/// exists. A source is never moved to a lower number: that could land on
/// the pipe `Command` uses to report a failed `exec`, and the failure would
/// then look like a start.
pub(super) fn inherit(command: &mut Command, sources: &[Source]) {
    use std::os::unix::process::CommandExt as _;

    if sources.is_empty() {
        return;
    }
    // Resolve caller-provided AsFd implementations before fork. Keep
    // each owner in the hook alongside the number used in the child.
    let held: Vec<_> = sources
        .iter()
        .map(|source| (Arc::clone(source), source.as_fd().as_raw_fd()))
        .collect();
    // SAFETY: the hook calls only `fcntl`, which is async-signal-safe, on
    // descriptors the closure keeps open, and it allocates nothing.
    unsafe {
        command.pre_exec(move || {
            for &(_, fd) in &held {
                let flags = libc::fcntl(fd, libc::F_GETFD);
                if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }
}

/// Open `path` with `flags`, close-on-exec, creating it with `mode` when
/// the flags say so.
pub(super) fn open(path: &Path, flags: libc::c_int, mode: libc::c_uint) -> io::Result<OwnedFd> {
    let name = CString::new(path.as_os_str().as_bytes())
        .map_err(|_nul| io::Error::from(io::ErrorKind::InvalidInput))?;
    // SAFETY: `name` is a NUL-terminated string that outlives the call.
    let fd = unsafe { libc::open(name.as_ptr(), flags | libc::O_CLOEXEC, mode) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` was just opened and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// The device, inode and mode of the open object.
pub(super) fn status(fd: BorrowedFd<'_>) -> io::Result<(u64, u64, libc::mode_t)> {
    // SAFETY: an all-zero `stat` is a valid value for the kernel to fill.
    let mut stat: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is open for the call and `stat` is a valid out pointer.
    if unsafe { libc::fstat(fd.as_raw_fd(), &raw mut stat) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((unsigned(stat.st_dev), unsigned(stat.st_ino), stat.st_mode))
}

/// A device or inode number as the 64 bits the standard library reports.
/// The C types differ by platform, signed on some, and all fit.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "every platform's dev_t and ino_t is at most 64 bits, and a signed one keeps its \
              bits as std's MetadataExt does"
)]
fn unsigned(value: impl Into<i128>) -> u64 {
    value.into() as u64
}

/// Open `path` without following a link and check that the object opened is
/// the one at that path.
#[cfg(target_os = "linux")]
pub(super) fn open_pinned(path: &Path) -> Result<Source> {
    let fd = open(path, libc::O_PATH | libc::O_NOFOLLOW, 0)
        .map_err(|error| Error::io("open mount source", path, error))?;
    let failed = |error| Error::io("inspect mount source", path, error);
    let named = Path::new("/proc/self/fd").join(fd.as_raw_fd().to_string());
    let physical = named.read_link().map_err(failed)?;
    let (_, _, mode) = status(fd.as_fd()).map_err(failed)?;
    if physical != path || mode & libc::S_IFMT == libc::S_IFLNK {
        return Err(Error::Changed {
            path: path.to_path_buf(),
        });
    }
    prepare(Arc::new(fd))
}
