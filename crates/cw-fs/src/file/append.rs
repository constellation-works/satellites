//! Appending one record to a log.

#![expect(
    clippy::disallowed_types,
    reason = "append is the file adapter: it opens the log with owner only mode and holds the \
        handle it writes to"
)]

use std::fs::File;
use std::io;
use std::path::Path;

use super::names_no_file;
use super::open::{Access, open_regular};
use crate::error::{Error, Result};
use crate::inspect::check_owner_and_mode;
use crate::sync::sync_parent;

/// Append `line` to `path` in one write and flush it, creating the file
/// `0600` when it is absent.
///
/// The whole record goes to one `write` call on an `O_APPEND` descriptor; a
/// caller that holds a [`crate::Lock`] keeps records from interleaving. The
/// operating system may accept fewer bytes than asked (a full disk, a
/// quota, a signal): that short write is returned as an error rather than
/// finished with a second call, and it leaves the accepted prefix at the end
/// of the file. A reader of the log must treat a final line without its
/// terminator as torn. The next append follows those bytes directly, on the
/// same line, so a writer that must keep records apart ends the torn line
/// first. A call interrupted before it wrote anything is made again. A file
/// this call creates is flushed with its metadata, and its directory is
/// flushed too, so the new name survives a crash.
///
/// An existing file is opened only when it is a regular file, owned by this
/// user and open to no other: a link is refused, not followed.
///
/// # Errors
///
/// [`Error::Symlink`], [`Error::NotRegular`], [`Error::ForeignOwner`] or
/// [`Error::Permissions`] for an existing file that is refused;
/// [`Error::Io`] for an empty path (its source is
/// [`std::io::ErrorKind::InvalidInput`]) or when a step fails, a short write
/// included (its source is [`std::io::ErrorKind::WriteZero`]). An error
/// from the directory flush ("sync directory") comes after the line is
/// already in the new file.
pub fn append(path: &Path, line: &[u8]) -> Result<()> {
    if path.as_os_str().is_empty() {
        return Err(names_no_file("append to", path));
    }
    let (mut file, created) = match create(path) {
        Ok(file) => (file, true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let file = open_regular(path, Access::Append, "open")?;
            let meta = file
                .metadata()
                .map_err(|error| Error::io("inspect", path, error))?;
            check_owner_and_mode(path, &meta, "600")?;
            (file, false)
        }
        Err(error) => return Err(Error::io("create", path, error)),
    };
    let written =
        write_once(&mut file, line).map_err(|error| Error::io("append to", path, error))?;
    if written != line.len() {
        return Err(Error::io(
            "append to",
            path,
            io::Error::new(
                io::ErrorKind::WriteZero,
                format!("short write: {written} of {} bytes", line.len()),
            ),
        ));
    }
    let flushed = if created {
        file.sync_all()
    } else {
        file.sync_data()
    };
    flushed.map_err(|error| Error::io("sync", path, error))?;
    if created { sync_parent(path) } else { Ok(()) }
}

/// One `write` of `line`, made again only while it is interrupted, which
/// means it wrote nothing.
pub(super) fn write_once(writer: &mut impl io::Write, line: &[u8]) -> io::Result<usize> {
    loop {
        match writer.write(line) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            written => return written,
        }
    }
}

/// Create `path` `0600` for appending, refusing a name that is taken (a
/// link included) with `AlreadyExists`.
fn create(path: &Path) -> io::Result<File> {
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}
