//! The reader through the public API, on temporary roots: it creates no
//! file and changes none but a shared index, leaves a writer in the same
//! process unaffected, refuses a write, and reads a copy with no WAL
//! through `immutable=1`.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "reader fixture: copies and chmods raw database and sidecar files that a reader must \
        not write to"
)]

use cw_base::Kind;
use cw_sqlite::{Db, Error, Step};
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::SystemTime;

const MIGRATIONS: &[Step] = &[Step::sql("CREATE TABLE t (v INTEGER NOT NULL) STRICT;")];

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Boxed = Box<dyn std::error::Error>;

/// Restores a directory's mode when dropped, so the temporary root can be
/// removed even when an assertion fails.
struct Writable<'a>(&'a Path);

impl Drop for Writable<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
    }
}

fn insert(db: &Db, value: i64) -> Result<(), Boxed> {
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (?1)", [value])?;
        Ok(())
    })
}

fn count(reader: &cw_sqlite::Reader) -> Result<i64, Boxed> {
    Ok(reader.query_row("SELECT count(*) FROM t", [], |row| row.get(0))?)
}

/// Every entry in `dir` with its size and modification time.
fn snapshot(dir: &Path) -> std::io::Result<Vec<(String, u64, SystemTime)>> {
    let mut entries = std::fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            let meta = entry.metadata()?;
            Ok((
                entry.file_name().to_string_lossy().into_owned(),
                meta.len(),
                meta.modified()?,
            ))
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

#[test]
fn read_creates_and_changes_no_file() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);

    let err = db.read().err().ok_or("a missing database was read")?;
    assert!(matches!(err, Error::Missing { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::NotFound);
    assert_eq!(snapshot(root.path())?, vec![]);

    insert(&db, 1)?;
    // A shared index: the reader may update the `-shm` in place, and
    // nothing else.
    let before = snapshot(root.path())?;
    let reader = db.read()?;
    assert_eq!(count(&reader)?, 1);
    drop(reader);
    let after = snapshot(root.path())?;
    assert_eq!(after.len(), before.len(), "{after:?}");
    for (was, is) in before.iter().zip(&after) {
        if was.0.ends_with("-shm") {
            assert_eq!((&was.0, was.1), (&is.0, is.1));
        } else {
            assert_eq!(was, is);
        }
    }

    // An index this process cannot write is opened read-only: nothing changes.
    let shm = root.path().join("store.db-shm");
    std::fs::set_permissions(&shm, std::fs::Permissions::from_mode(0o400))?;
    let before = snapshot(root.path())?;
    let reader = db.read()?;
    assert_eq!(count(&reader)?, 1);
    drop(reader);
    assert_eq!(snapshot(root.path())?, before);
    Ok(())
}

#[test]
fn a_write_commits_while_a_reader_in_the_same_process_is_alive() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let reader = db.read()?;

    insert(&db, 2)?;

    assert_eq!(count(&reader)?, 1, "the reader keeps its snapshot");
    drop(reader);
    assert_eq!(count(&db.read()?)?, 2);
    Ok(())
}

#[test]
fn a_write_through_a_reader_is_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let reader = db.read()?;
    assert!(reader.execute("INSERT INTO t VALUES (2)", []).is_err());
    assert!(reader.execute_batch("CREATE TABLE u (v INTEGER)").is_err());
    assert_eq!(count(&reader)?, 1);
    Ok(())
}

#[test]
fn a_copy_with_no_wal_in_a_read_only_directory_is_read_as_immutable() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    insert(&db, 2)?;

    let copy_dir = root.path().join("copy");
    std::fs::create_dir(&copy_dir)?;
    std::fs::set_permissions(&copy_dir, std::fs::Permissions::from_mode(0o700))?;
    let copy = Db::new(copy_dir.join("store.db"), MIGRATIONS);
    std::fs::copy(db.path(), copy.path())?;
    std::fs::set_permissions(&copy_dir, std::fs::Permissions::from_mode(0o500))?;
    let _restore = Writable(&copy_dir);

    let reader = copy.read()?;
    assert!(reader.immutable(), "the copy was read without the fallback");
    assert_eq!(count(&reader)?, 2);
    assert!(!db.read()?.immutable());
    Ok(())
}

#[test]
fn the_immutable_fallback_is_refused_when_the_wal_has_content() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;

    let copy_dir = root.path().join("copy");
    std::fs::create_dir(&copy_dir)?;
    std::fs::set_permissions(&copy_dir, std::fs::Permissions::from_mode(0o700))?;
    let copy = Db::new(copy_dir.join("store.db"), MIGRATIONS);
    let mut wal = db.path().as_os_str().to_os_string();
    wal.push("-wal");
    let mut copy_wal = copy.path().as_os_str().to_os_string();
    copy_wal.push("-wal");
    std::fs::copy(db.path(), copy.path())?;
    std::fs::copy(&wal, &copy_wal)?;
    assert!(std::fs::metadata(&copy_wal)?.len() > 0);
    std::fs::set_permissions(&copy_dir, std::fs::Permissions::from_mode(0o500))?;
    let _restore = Writable(&copy_dir);

    match copy.read() {
        Ok(reader) => assert!(!reader.immutable(), "the WAL's pages were ignored"),
        Err(error) => assert!(!matches!(error, Error::Missing { .. }), "{error:?}"),
    }
    Ok(())
}
