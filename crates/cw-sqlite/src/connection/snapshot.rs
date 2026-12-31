//! Pin the main file through SQLite's own VFS before choosing a read path.
//! A separate std::fs::File would drop this process's SQLite locks on close.

use rusqlite::{Connection, MAIN_DB, OpenFlags, ffi};
use std::io::{self, Read};
use std::path::Path;
use std::ptr;

use super::file::{holds_no_page, missing_sidecars, sidecar, wal_has_content};
use super::reader::{self, Reader};
use super::{Deadline, inspect, resolve};
use crate::{Error, Result, Step};

/// An otherwise idle SQLite connection owns the file. No SQL runs on it:
/// the pager must neither touch the sidecars nor change our lock level.
struct Main {
    owner: Connection,
    file: *mut ffi::sqlite3_file,
    methods: ffi::sqlite3_io_methods,
    offset: i64,
}

impl Main {
    fn open(real: &Path) -> rusqlite::Result<Self> {
        let owner = Connection::open_with_flags(
            real,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
                | OpenFlags::SQLITE_OPEN_NOFOLLOW
                | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE,
        )?;
        let mut file: *mut ffi::sqlite3_file = ptr::null_mut();
        // SAFETY: FILE_POINTER writes one sqlite3_file pointer owned by the
        // live connection. The constant main name is NUL terminated.
        check(unsafe {
            ffi::sqlite3_file_control(
                owner.handle(),
                c"main".as_ptr(),
                ffi::SQLITE_FCNTL_FILE_POINTER,
                (&raw mut file).cast(),
            )
        })?;
        // SAFETY: SQLite keeps the main file and its VFS table alive until
        // close. We keep owner private and never replace its database.
        let methods = unsafe { file.as_ref().and_then(|handle| handle.pMethods.as_ref()) }
            .copied()
            .ok_or(rusqlite::Error::InvalidQuery)?;
        Ok(Self {
            owner,
            file,
            methods,
            offset: 0,
        })
    }

    /// Whether SQLite could only open the file read-only, which it does
    /// without a word. It answers from its own state and touches no file.
    fn is_read_only(&self) -> rusqlite::Result<bool> {
        self.owner.is_readonly(MAIN_DB)
    }

    fn lock(&self, level: i32) -> rusqlite::Result<()> {
        let lock = self.methods.xLock.ok_or(rusqlite::Error::InvalidQuery)?;
        // SAFETY: the VFS owns this open file. We request SHARED first,
        // then EXCLUSIVE only while holding SHARED.
        check(unsafe { lock(self.file, level) })
    }

    fn unlock(&self, level: i32) -> rusqlite::Result<()> {
        let unlock = self.methods.xUnlock.ok_or(rusqlite::Error::InvalidQuery)?;
        // SAFETY: the VFS owns this open file. We only downgrade a lock we
        // already hold, back to SHARED or NONE.
        check(unsafe { unlock(self.file, level) })
    }

    fn copy(mut self) -> rusqlite::Result<Connection> {
        let size = self
            .methods
            .xFileSize
            .ok_or(rusqlite::Error::InvalidQuery)?;
        let mut bytes = 0;
        // SAFETY: the file is pinned and the output is one writable i64.
        check(unsafe { size(self.file, &raw mut bytes) })?;
        let len = usize::try_from(bytes).map_err(|_| rusqlite::Error::InvalidQuery)?;
        let mut conn = Connection::open_in_memory()?;
        // rusqlite 0.43 makes the slice it hands to `read` over memory that
        // SQLite has not initialised. `read` below only writes to it, in full or
        // not at all, and must keep to that.
        conn.deserialize_read_exact(MAIN_DB, &mut self, len, true)?;
        Ok(conn)
    }
}

impl Drop for Main {
    fn drop(&mut self) {
        if let Some(unlock) = self.methods.xUnlock {
            // SAFETY: owner is still alive. Drop any partial upgrade too.
            unsafe { unlock(self.file, ffi::SQLITE_LOCK_NONE) };
        }
    }
}

impl Read for Main {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let read = self
            .methods
            .xRead
            .ok_or_else(|| io::Error::other("missing VFS read"))?;
        let len = buf.len().min(1024 * 1024);
        let amount = i32::try_from(len).map_err(io::Error::other)?;
        // SAFETY: the source stays exclusively locked and buf has at least
        // amount writable bytes. SQLite fills the entire range on success.
        check(unsafe { read(self.file, buf.as_mut_ptr().cast(), amount, self.offset) })
            .map_err(io::Error::other)?;
        // sqlite3_deserialize requires rollback format. Translate only the
        // two WAL format bytes of the private copy, never the source.
        if self.offset == 0 && buf.get(18..20) == Some(&[2, 2]) {
            buf[18..20].copy_from_slice(&[1, 1]);
        }
        self.offset += i64::from(amount);
        Ok(len)
    }
}

fn check(code: i32) -> rusqlite::Result<()> {
    if code == ffi::SQLITE_OK {
        Ok(())
    } else {
        Err(rusqlite::Error::SqliteFailure(ffi::Error::new(code), None))
    }
}

pub(crate) fn open(path: &Path, migrations: &[Step], deadline: Deadline) -> Result<Reader> {
    let real = resolve(path)?;
    let mut attempt = 0;
    loop {
        match once(path, &real, migrations, deadline) {
            Err(Error::Locked { .. }) if deadline.sleep_retry(attempt) => {
                attempt = attempt.saturating_add(1);
            }
            result => return result,
        }
    }
}

fn once(path: &Path, real: &Path, migrations: &[Step], deadline: Deadline) -> Result<Reader> {
    once_with_impl(path, real, migrations, deadline, || {})
}

#[cfg(test)]
pub(super) fn once_with(
    path: &Path,
    migrations: &[Step],
    deadline: Deadline,
    before_exclusive: impl FnOnce(),
) -> Result<Reader> {
    let real = resolve(path)?;
    once_with_impl(path, &real, migrations, deadline, before_exclusive)
}

fn once_with_impl(
    path: &Path,
    real: &Path,
    migrations: &[Step],
    deadline: Deadline,
    before_exclusive: impl FnOnce(),
) -> Result<Reader> {
    if !inspect(real)? || holds_no_page(path, real)? {
        return Err(Error::Missing {
            path: path.to_owned(),
        });
    }
    let sqlite = |source| Error::sqlite("take a snapshot of", path, source);
    let main = Main::open(real).map_err(sqlite)?;
    main.lock(ffi::SQLITE_LOCK_SHARED).map_err(sqlite)?;
    refuse_journal(path, real)?;
    // Last-close deletion requires EXCLUSIVE. Hold SHARED until SQLite has
    // pinned its WAL snapshot, so the checked companions cannot disappear.
    if missing_sidecars(real)?.is_empty() {
        return reader::open_strict(path, migrations, deadline);
    }
    // An exclusive lock needs a descriptor open for writing.
    if main.is_read_only().map_err(sqlite)? {
        return Err(Error::ReadOnly {
            path: path.to_owned(),
        });
    }
    before_exclusive();
    // Every active WAL connection holds SHARED. Exclude even a racing first
    // writer, then recheck all companions under the exclusive lock.
    main.lock(ffi::SQLITE_LOCK_EXCLUSIVE).map_err(sqlite)?;
    refuse_journal(path, real)?;
    if !inspect(real)? || holds_no_page(path, real)? {
        return Err(Error::Missing {
            path: path.to_owned(),
        });
    }
    if wal_has_content(real)? {
        let missing = missing_sidecars(real)?;
        if missing.is_empty() {
            // A writer created both sidecars between the SHARED check and the
            // EXCLUSIVE lock. Downgrade back to SHARED so strict open can take
            // its own read lock without racing last-close deletion.
            main.unlock(ffi::SQLITE_LOCK_SHARED).map_err(sqlite)?;
            return reader::open_strict(path, migrations, deadline);
        }
        return Err(Error::WalUnavailable {
            path: path.to_owned(),
            missing: missing.iter().map(|suffix| sidecar(path, suffix)).collect(),
            source: None,
        });
    }
    reader::from_copy(main.copy().map_err(sqlite)?, path, migrations, deadline)
}

fn refuse_journal(path: &Path, real: &Path) -> Result<()> {
    if cw_fs::inspect_file(&sidecar(real, "-journal"))? {
        return Err(Error::RollbackJournal {
            path: path.to_owned(),
        });
    }
    Ok(())
}
