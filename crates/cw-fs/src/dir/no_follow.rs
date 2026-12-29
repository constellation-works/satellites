//! Descriptor-relative creation through a link-free Unix path.

#[cfg(test)]
mod tests;

use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, Stat};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::io;
use std::os::fd::OwnedFd;
use std::path::{Component, Path, PathBuf};

use crate::error::{Error, Result};

const DIRECTORY: OFlags = OFlags::DIRECTORY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

#[cfg(target_os = "linux")]
const OPEN: OFlags = DIRECTORY.union(OFlags::PATH);

// Darwin sys/fcntl.h defines O_SEARCH as O_EXEC | O_DIRECTORY.
// rustix 1.1 exposes O_DIRECTORY but has no Darwin O_SEARCH constant.
#[cfg(target_os = "macos")]
const OPEN: OFlags = DIRECTORY.union(OFlags::from_bits_retain(0x4000_0000));

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const OPEN: OFlags = DIRECTORY.union(OFlags::RDONLY);

struct Entry<'path> {
    parent: &'path OwnedFd,
    name: &'path OsStr,
    path: &'path Path,
}

impl Entry<'_> {
    fn ensure(&self) -> Result<OwnedFd> {
        match self.open() {
            Ok(child) => return Ok(child),
            Err(Errno::NOENT) => {}
            Err(err) => return Err(self.failure("open directory", err)),
        }
        self.create()
    }

    fn create(&self) -> Result<OwnedFd> {
        match fs::mkdirat(self.parent, self.name, Mode::RWXU) {
            Ok(()) => self.created(),
            Err(Errno::EXIST) => self
                .open()
                .map_err(|err| self.failure("open directory", err)),
            Err(err) => Err(self.failure("create directory", err)),
        }
    }

    fn open(&self) -> rustix::io::Result<OwnedFd> {
        let result = fs::openat(self.parent, self.name, OPEN, Mode::empty());
        #[cfg(target_os = "macos")]
        if matches!(result, Err(Errno::ACCESS)) {
            // The umask may have removed search but left read permission.
            return fs::openat(
                self.parent,
                self.name,
                DIRECTORY | OFlags::RDONLY,
                Mode::empty(),
            );
        }
        result
    }

    fn created(&self) -> Result<OwnedFd> {
        match self.open() {
            Ok(child) => self.finish(&child),
            #[cfg(target_os = "macos")]
            Err(Errno::ACCESS) => self.unreadable(),
            Err(err) => Err(self.failure("open new directory", err)),
        }
    }

    fn finish(&self, child: &OwnedFd) -> Result<OwnedFd> {
        let before = self.inspect(child)?;
        self.validate(&before)?;
        if Mode::from_raw_mode(before.st_mode) != Mode::RWXU {
            restore(child).map_err(|err| self.failure("set directory mode", err))?;
        }
        self.verify(&before)
    }

    #[cfg(target_os = "macos")]
    fn unreadable(&self) -> Result<OwnedFd> {
        let before = fs::statat(self.parent, self.name, AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|err| self.failure("inspect directory", err))?;
        self.validate(&before)?;
        if !matches!(before.st_mode & 0o777, 0o200 | 0) {
            return Err(self.failure("open new directory", Errno::ACCESS));
        }
        self.restore_by_name(&before)
    }

    #[cfg(target_os = "macos")]
    fn restore_by_name(&self, before: &Stat) -> Result<OwnedFd> {
        fs::chmodat(
            self.parent,
            self.name,
            Mode::RWXU,
            AtFlags::SYMLINK_NOFOLLOW,
        )
        .map_err(|err| self.failure("set directory mode", err))?;
        self.verify(before)
    }

    fn validate(&self, child: &Stat) -> Result<()> {
        let parent = self.inspect(self.parent)?;
        if FileType::from_raw_mode(child.st_mode) != FileType::Directory
            || child.st_uid != rustix::process::geteuid().as_raw()
            || child.st_dev != parent.st_dev
            || child.st_mode & 0o077 != 0
        {
            return Err(self.failure("validate new directory", Errno::PERM));
        }
        Ok(())
    }

    fn inspect(&self, dir: &OwnedFd) -> Result<Stat> {
        fs::fstat(dir).map_err(|err| self.failure("inspect directory", err))
    }

    fn verify(&self, before: &Stat) -> Result<OwnedFd> {
        let child = self
            .open()
            .map_err(|err| self.failure("reopen directory", err))?;
        let after = self.inspect(&child)?;
        if (after.st_dev, after.st_ino, after.st_uid)
            != (before.st_dev, before.st_ino, before.st_uid)
            || Mode::from_raw_mode(after.st_mode) != Mode::RWXU
        {
            return Err(self.failure("verify new directory", Errno::PERM));
        }
        Ok(child)
    }

    fn failure(&self, action: &'static str, err: Errno) -> Error {
        if fs::statat(self.parent, self.name, AtFlags::SYMLINK_NOFOLLOW)
            .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::Symlink)
        {
            return Error::Symlink {
                path: self.path.to_path_buf(),
            };
        }
        Error::io(action, self.path, err.into())
    }
}

/// Create each missing directory with mode `0700`, restoring owner permissions
/// removed by the umask. Refuse links at every component, including system
/// links such as macOS's `/var`. Keep existing directories' modes and owners.
/// Check the result with [`crate::inspect_dir`] if an existing destination
/// must also be private. Mode checks do not inspect access control lists.
/// Use [`super::create_private_dir`] for paths that may contain links.
///
/// As elsewhere in this crate, callers supply trusted ancestors and trust
/// processes of the same user. POSIX `mkdirat` returns no descriptor, so a
/// replacement before the first inspection cannot always be distinguished.
/// Linux may need procfs to restore permissions. On macOS a new directory
/// with mode `0200` or `0000` may require a no-follow update by name between
/// identity checks. Other Unix platforms may require read permission to
/// open a directory for repair. No parent directory is flushed.
///
/// # Errors
///
/// Returns [`Error::Symlink`] for a detected link and [`Error::Io`] for an
/// empty path, a parent component, or failure to open, create or verify a
/// directory. A failure can leave newly created directories in place.
pub fn create_private_dir_no_follow(dir: &Path) -> Result<()> {
    if dir.as_os_str().is_empty()
        || dir
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(Error::io(
            "resolve directory",
            dir,
            io::ErrorKind::InvalidInput.into(),
        ));
    }
    let anchor = if dir.is_absolute() { "/" } else { "." };
    let mut parent = fs::open(anchor, OPEN, Mode::empty())
        .map_err(|err| Error::io("open directory", anchor, err.into()))?;
    let mut path = PathBuf::new();
    for part in dir.components() {
        path.push(part);
        if let Component::Normal(name) = part {
            parent = Entry {
                parent: &parent,
                name,
                path: &path,
            }
            .ensure()?;
        }
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn restore(child: &OwnedFd) -> rustix::io::Result<()> {
    fs::fchmod(child, Mode::RWXU)
}

#[cfg(target_os = "linux")]
fn restore(child: &OwnedFd) -> rustix::io::Result<()> {
    use std::os::fd::AsRawFd as _;

    // O_PATH works even for mode 0000 but cannot be passed to fchmod.
    // Use the live descriptor's kernel link only on a verified procfs.
    let table = fs::open("/proc/self/fd", OPEN, Mode::empty())?;
    if fs::fstatfs(&table)?.f_type != fs::PROC_SUPER_MAGIC {
        return Err(Errno::OPNOTSUPP);
    }
    let name = child.as_raw_fd().to_string();
    let target = fs::statat(&table, name.as_str(), AtFlags::empty())?;
    let original = fs::fstat(child)?;
    if (target.st_dev, target.st_ino) != (original.st_dev, original.st_ino) {
        return Err(Errno::PERM);
    }
    fs::chmodat(&table, name.as_str(), Mode::RWXU, AtFlags::empty())
}
