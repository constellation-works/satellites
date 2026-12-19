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

#![expect(
    clippy::disallowed_methods,
    reason = "the run directory adapter: it creates one directory exclusively, reads the owner \
              record and removes exactly the names it created, none of which cw-fs offers"
)]

use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result, absolute};
use crate::process::{StartKey, start_key};

/// The mode of a run directory.
const DIR_MODE: u32 = 0o700;

/// The random bytes in a run directory's name.
const NAME_BYTES: usize = 8;

/// The file that names the process serving a run's socket.
const OWNER_NAME: &str = "owner";

/// The socket's name inside a run's directory.
const SOCKET_NAME: &str = "broker.sock";

/// One run's private directory and the path of the socket in it.
///
/// Dropping it removes the socket, the owner file and the directory, so a
/// failure anywhere between creating it and serving leaves nothing behind.
/// Anything else found inside is left in place, and the directory with it.
#[derive(Debug)]
pub struct RunSocket {
    dir: PathBuf,
    socket: PathBuf,
}

impl RunSocket {
    /// Sweep `parent`, then create `<parent>/<random>/` at mode `0700` and
    /// reserve the socket path in it.
    ///
    /// `parent` is created if it is missing, one component at a time and
    /// never through a link. It and every directory above it are checked as
    /// [`cw_fs::dir::private_root`] checks them: the parent itself owned by this
    /// user at mode `0700` and not a link, each ancestor owned by this user
    /// or root and not writable by others. The socket path's length is
    /// checked before anything is created.
    ///
    /// The owner file is written only when this process's start time can be
    /// read. Without it [`Self::sweep_orphaned`] never removes the
    /// directory, and only dropping the value does.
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
        sweep(parent);
        fs::DirBuilder::new()
            .mode(DIR_MODE)
            .create(&dir)
            .map_err(|error| Error::io("create broker run directory", &dir, error))?;
        // From here a failure drops `created`, which removes the directory.
        let created = Self { dir, socket };
        if let Some(owner) = start_key(std::process::id()) {
            let record = format!("{} {}\n", owner.pid, owner.start);
            let path = created.dir.join(OWNER_NAME);
            cw_fs::write_atomic(&path, record.as_bytes()).map_err(|error| {
                Error::io("record broker owner in", &path, io::Error::other(error))
            })?;
        }
        Ok(created)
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

    /// Remove the run directories under `parent` whose recorded owner is no
    /// longer that process.
    ///
    /// A server that exits normally removes its own directory. One that was
    /// killed cannot, so whoever stops a run, and every later
    /// [`Self::create`], sweeps. A directory with no readable owner record
    /// is left alone: it is being created right now, or it is not this
    /// crate's to remove. Nothing is swept unless `parent` is a private
    /// directory of this user, and nothing is reported: a directory that
    /// could not be removed is tried again by the next sweep.
    pub fn sweep_orphaned(parent: &Path) {
        if parent.is_absolute() && matches!(cw_fs::dir::private_root(parent, false), Ok(Some(_))) {
            sweep(parent);
        }
    }
}

impl Drop for RunSocket {
    fn drop(&mut self) {
        // Nothing can be done about a failure here, and the next sweep
        // retries once this process is gone.
        let _ = remove_run_dir(&self.dir);
    }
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

fn random_name() -> Result<String> {
    let mut bytes = [0u8; NAME_BYTES];
    getrandom::fill(&mut bytes).map_err(|error| Error::Kernel {
        action: "read the OS random source",
        source: io::Error::other(error.to_string()),
    })?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn read_owner(dir: &Path) -> Option<StartKey> {
    let path = dir.join(OWNER_NAME);
    if !fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let mut fields = text.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let start = fields.next()?.parse().ok()?;
    Some(StartKey { pid, start })
}

/// Remove the two names this crate creates, then the directory. A directory
/// that holds anything else stays, with an error.
fn remove_run_dir(dir: &Path) -> io::Result<()> {
    for name in [SOCKET_NAME, OWNER_NAME] {
        match fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    match fs::remove_dir(dir) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn sweep(parent: &Path) {
    let Ok(entries) = fs::read_dir(parent) else {
        return;
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir()) {
            continue;
        }
        let Some(owner) = read_owner(&dir) else {
            continue;
        };
        if start_key(owner.pid) == Some(owner) {
            continue;
        }
        let _ = remove_run_dir(&dir);
    }
}
