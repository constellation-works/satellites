//! Where a run's socket lives.
//!
//! Each run gets its own `0700` directory under a parent the caller names,
//! holding `broker.sock` and an `owner` file that names the serving process.
//! The directory's name is random only to avoid collisions; it is not a
//! credential. The parent must be a private directory of this user that no
//! sandbox may write, so no confined process can replace or unlink another
//! run's socket.
//!
//! A path that does not fit a socket address is refused, never moved to a
//! temporary directory: a sandbox may be given a private `/tmp`, or be able
//! to write the shared one.
//!
//! Removal is conservative. A run directory is removed by the value that
//! created it, which removes only what it created, and by a sweep, which
//! removes only a directory whose recorded owner is confirmed gone and
//! which holds nothing but this crate's two names. Whatever a sweep is not
//! sure of it leaves untouched and reports.

#![expect(
    clippy::disallowed_methods,
    reason = "the run directory adapter: it creates one directory exclusively, reads the owner \
              record and removes exactly the names it created, none of which cw-fs offers"
)]

use std::fs;
use std::io::{self, Read as _};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{FileTypeExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};

use super::peer::effective_uid;
use crate::error::{Error, Result, absolute};
use crate::path::create_private_dir;
use crate::process::{Presence, StartKey, presence, start_key};

/// The random bytes in a run directory's name.
const NAME_BYTES: usize = 8;

/// The longest owner record: a pid, a space, a start time and a newline.
const MAX_OWNER_BYTES: u64 = 32;

/// The file that names the process serving a run's socket.
const OWNER_NAME: &str = "owner";

/// The socket's name inside a run's directory.
const SOCKET_NAME: &str = "broker.sock";

/// Why a sweep left a run directory in place though no running owner was
/// confirmed for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// It has no owner record: it is being created right now, its owner's
    /// start time could not be read, or it is not this crate's.
    NoOwnerRecord,
    /// Its owner record is not a regular file of this user holding exactly
    /// `<pid> <start>` and a newline.
    BadOwnerRecord,
    /// Whether the recorded owner still runs could not be established.
    OwnerUnknown {
        /// The pid the record names.
        pid: u32,
    },
    /// Its owner is gone, and the directory or something in it is not what
    /// this crate creates: another user's, another kind of file, or
    /// another name.
    NotOurs,
    /// Its owner is gone and removing it failed.
    Failed {
        /// The kind of the error that stopped the removal.
        kind: io::ErrorKind,
    },
}

/// What one sweep of a broker directory did. The crate logs nothing: a
/// caller that wants a record of a sweep reads this.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Sweep {
    /// The run directories removed.
    pub removed: Vec<PathBuf>,
    /// The run directories left in place with no running owner confirmed,
    /// each with why. Nothing in them was touched, except after
    /// [`Kept::Failed`]. A directory whose owner runs is not listed.
    pub kept: Vec<(PathBuf, Kept)>,
}

/// One run's private directory and the path of the socket in it.
///
/// Dropping it removes what it created: the owner file, the socket once a
/// server has bound it, and the directory. So a failure anywhere between
/// creating it and serving leaves nothing of its own behind. Anything else
/// found inside is left in place, and the directory with it;
/// [`Self::remove`] reports that, and a drop cannot.
#[derive(Debug)]
pub struct RunSocket {
    dir: PathBuf,
    socket: PathBuf,
    swept: Sweep,
    /// The owner file was written by this value.
    recorded: bool,
    /// The socket was bound by this value's server.
    bound: bool,
    removed: bool,
}

impl RunSocket {
    /// Sweep `parent`, then create `<parent>/<random>/` at mode `0700` and
    /// reserve the socket path in it.
    ///
    /// `parent` is created if it is missing, one component at a time. On
    /// Unix, it and every directory above it are checked as
    /// [`cw_fs::dir::private_root`] checks them: `parent` itself must be
    /// owned by this user, not a link, and carry no group or other
    /// permission bits (`0700` when created here); each ancestor must be
    /// owned by this user or root and, if group or others can write to
    /// it, carry the sticky bit, as on `/tmp`. An ancestor that is a
    /// link is accepted only when root owns the link, and its target is
    /// checked the same way. The socket path's length is checked before
    /// anything is created.
    ///
    /// The owner file is written only when this process's start time can be
    /// read. Without it [`Self::sweep_orphaned`] never removes the
    /// directory, and only this value does.
    ///
    /// # Errors
    ///
    /// [`Error::Relative`] for a relative parent, [`Error::SocketPath`] when
    /// the socket path would not fit a socket address, [`Error::Parent`]
    /// when the parent is refused, [`Error::Kernel`] when the random name
    /// cannot be drawn, and [`Error::Io`] when the run directory or its
    /// owner file cannot be created.
    pub fn create(parent: &Path) -> Result<Self> {
        absolute("broker directory", parent)?;
        let dir = parent.join(random_name()?);
        let socket = dir.join(SOCKET_NAME);
        check_socket_path_length(&socket)?;

        match cw_fs::dir::private_root(parent, true) {
            Ok(Some(_)) => {}
            Ok(None) => {
                return Err(Error::Parent {
                    path: parent.to_path_buf(),
                    source: "the directory could not be created".into(),
                });
            }
            Err(error) => {
                return Err(Error::Parent {
                    path: parent.to_path_buf(),
                    source: Box::new(error),
                });
            }
        }
        let swept = sweep(parent, &presence);
        create_private_dir(&dir)
            .map_err(|error| Error::io("create broker run directory", &dir, error))?;
        // From here a failure drops `created`, which removes the directory.
        let mut created = Self {
            dir,
            socket,
            swept,
            recorded: false,
            bound: false,
            removed: false,
        };
        if let Some(owner) = start_key(std::process::id()) {
            let path = created.dir.join(OWNER_NAME);
            // Set first: a write that failed part-way may have left the name.
            created.recorded = true;
            cw_fs::write_atomic(&path, owner_record(owner).as_bytes()).map_err(|error| {
                Error::io("record broker owner in", &path, io::Error::other(error))
            })?;
        }
        Ok(created)
    }

    /// Remove the run directories under `parent` whose recorded owner is
    /// confirmed gone, and say what was removed and what was left.
    ///
    /// A server that exits normally removes its own directory. One that was
    /// killed cannot, so whoever stops a run, and every later
    /// [`Self::create`], sweeps. A directory is removed only when all of
    /// this holds: it is a directory of this user; its owner record is a
    /// regular file of this user holding exactly a pid and a start time;
    /// the kernel has no process with that pid, or the process with that
    /// pid has another start time; and it holds nothing but this user's
    /// socket and owner file. Anything short of that is left untouched and
    /// listed in [`Sweep::kept`], an owner the kernel could not describe
    /// included.
    ///
    /// Nothing is swept unless `parent` is a private directory of this
    /// user; the report is then empty.
    pub fn sweep_orphaned(parent: &Path) -> Sweep {
        if parent.is_absolute() && matches!(cw_fs::dir::private_root(parent, false), Ok(Some(_))) {
            sweep(parent, &presence)
        } else {
            Sweep::default()
        }
    }

    /// The directory that holds the socket.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The path the socket is bound at.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.socket
    }

    /// What the sweep made by [`Self::create`] did.
    #[must_use]
    pub fn swept(&self) -> &Sweep {
        &self.swept
    }

    /// Record that this value's server bound the socket, so that removal
    /// takes the socket with it. A name this value did not bind is never
    /// unlinked.
    pub(crate) fn bound(&mut self) {
        self.bound = true;
    }

    fn clean(&mut self) -> io::Result<()> {
        if self.removed {
            return Ok(());
        }
        self.removed = true;
        if self.bound {
            remove_own(&self.socket, Name::Socket)?;
        }
        if self.recorded {
            remove_own(&self.dir.join(OWNER_NAME), Name::Owner)?;
        }
        remove_dir(&self.dir)
    }

    /// Remove what this value created, and report a directory that could
    /// not be removed. Dropping the value does the same and reports nothing.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the directory is still there: it holds something
    /// this value did not create, which is left in place, or a removal
    /// failed.
    pub fn remove(mut self) -> Result<()> {
        self.clean()
            .map_err(|error| Error::io("remove broker run directory", &self.dir, error))
    }
}

impl Drop for RunSocket {
    fn drop(&mut self) {
        // Nothing can be reported from here. What stays is swept once this
        // process is gone, or stays for the caller if it is not this crate's.
        let _ = self.clean();
    }
}

/// One of the two names this crate creates in a run directory.
#[derive(Clone, Copy)]
enum Name {
    Owner,
    Socket,
}

/// Refuse a socket path that does not fit `sockaddr_un.sun_path` with its
/// terminating NUL: 107 bytes on Linux, 103 on macOS.
fn check_socket_path_length(socket: &Path) -> Result<()> {
    let limit =
        size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path) - 1;
    let length = socket.as_os_str().as_bytes().len();
    if length > limit {
        return Err(Error::SocketPath {
            path: socket.to_path_buf(),
            length,
            limit,
        });
    }
    Ok(())
}

/// Whether `metadata` is what this crate creates under `name`: this user's,
/// and a socket or a regular file. Never a link.
fn is_own(metadata: &fs::Metadata, name: Name) -> bool {
    let kind = metadata.file_type();
    metadata.uid() == effective_uid()
        && match name {
            Name::Owner => kind.is_file(),
            Name::Socket => kind.is_socket(),
        }
}

fn owner_record(owner: StartKey) -> String {
    format!("{} {}\n", owner.pid, owner.start)
}

fn random_name() -> Result<String> {
    let mut bytes = [0u8; NAME_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| Error::Kernel {
        action: "read the OS random source",
        source: io::Error::other(error.to_string()),
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// The owner record of a run directory: `Ok(None)` when there is none, and
/// `Err` when what is there is not a record this crate wrote.
#[expect(
    clippy::disallowed_types,
    reason = "cw-fs refuses a file open to others; a sweep judges a record by type and owner"
)]
fn read_owner(dir: &Path) -> std::result::Result<Option<StartKey>, Kept> {
    // Opened first and judged by what was opened, so a name swapped after a
    // check is not read. A link is not followed and a pipe does not block.
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(OWNER_NAME))
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Kept::BadOwnerRecord),
    };
    let metadata = file.metadata().map_err(|_error| Kept::BadOwnerRecord)?;
    if !is_own(&metadata, Name::Owner) {
        return Err(Kept::BadOwnerRecord);
    }
    let mut text = String::new();
    file.take(MAX_OWNER_BYTES + 1)
        .read_to_string(&mut text)
        .map_err(|_error| Kept::BadOwnerRecord)?;
    if text.len() as u64 > MAX_OWNER_BYTES {
        return Err(Kept::BadOwnerRecord);
    }
    let mut fields = text.split(' ');
    let owner = fields
        .next()
        .and_then(|pid| pid.parse().ok())
        .zip(
            fields
                .next()
                .and_then(|start| start.strip_suffix('\n'))
                .and_then(|start| start.parse().ok()),
        )
        .map(|(pid, start)| StartKey { pid, start });
    // Written back, the record must be the bytes that were read: no sign,
    // no padding, no field after the start time.
    match owner {
        Some(owner) if owner_record(owner) == text => Ok(Some(owner)),
        _ => Err(Kept::BadOwnerRecord),
    }
}

fn remove_dir(dir: &Path) -> io::Result<()> {
    match fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Unlink one of this crate's names, unless what is there is not this
/// crate's: that is left in place, and is an error.
fn remove_own(path: &Path, name: Name) -> io::Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if !is_own(&metadata, name) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "not a file this crate created",
        ));
    }
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Sweep `parent`, asking `presence` whether a recorded owner still runs.
pub(crate) fn sweep(parent: &Path, presence: &dyn Fn(u32) -> Presence) -> Sweep {
    let mut swept = Sweep::default();
    let Ok(entries) = fs::read_dir(parent) else {
        return swept;
    };
    let mut dirs: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    dirs.sort();
    for dir in dirs {
        // A link or a file beside the run directories is not one of them.
        let Ok(metadata) = fs::symlink_metadata(&dir) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        match sweep_one(&dir, &metadata, presence) {
            Ok(true) => swept.removed.push(dir),
            Ok(false) => {}
            Err(kept) => swept.kept.push((dir, kept)),
        }
    }
    swept
}

/// Remove one run directory if its owner is confirmed gone: `Ok(true)` when
/// removed, `Ok(false)` when its owner runs, and why it was kept otherwise.
fn sweep_one(
    dir: &Path,
    metadata: &fs::Metadata,
    presence: &dyn Fn(u32) -> Presence,
) -> std::result::Result<bool, Kept> {
    let Some(owner) = read_owner(dir)? else {
        return Err(Kept::NoOwnerRecord);
    };
    match presence(owner.pid) {
        Presence::Running(running) if running == owner => return Ok(false),
        // Another process has the pid now: the owner itself has ended.
        Presence::Gone | Presence::Running(_) => {}
        Presence::Unknown => return Err(Kept::OwnerUnknown { pid: owner.pid }),
    }
    // Look at everything before anything is unlinked, so a directory that
    // cannot be removed whole keeps its owner record and is reported again.
    if metadata.uid() != effective_uid() {
        return Err(Kept::NotOurs);
    }
    let failed = |error: io::Error| Kept::Failed { kind: error.kind() };
    for entry in fs::read_dir(dir).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let name = match entry.file_name().to_str() {
            Some(OWNER_NAME) => Name::Owner,
            Some(SOCKET_NAME) => Name::Socket,
            _ => return Err(Kept::NotOurs),
        };
        if !is_own(&fs::symlink_metadata(entry.path()).map_err(failed)?, name) {
            return Err(Kept::NotOurs);
        }
    }
    remove_own(&dir.join(SOCKET_NAME), Name::Socket).map_err(failed)?;
    remove_own(&dir.join(OWNER_NAME), Name::Owner).map_err(failed)?;
    remove_dir(dir).map_err(failed)?;
    Ok(true)
}
