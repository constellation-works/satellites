//! Opening a writer, through the public API on temporary roots: the files
//! it creates and refuses, and the pragmas it sets.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "open fixture: creates and changes the raw database files and modes that open must \
        inspect and refuse"
)]

use cw_base::Kind;
use cw_sqlite::rusqlite::ErrorCode;
use cw_sqlite::rusqlite::config::DbConfig;
use cw_sqlite::{Db, Error, Step};
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

const MIGRATIONS: &[Step] = &[Step::sql("CREATE TABLE t (v INTEGER) STRICT;")];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Restores directory and optional file permissions so temporary roots clean up.
struct Restore<'a> {
    dir: &'a Path,
    file: Option<&'a Path>,
}

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.dir, std::fs::Permissions::from_mode(0o700));
        if let Some(file) = self.file {
            let _ = std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn db_in(root: &Path) -> Db {
    Db::new(root.join("store.db"), MIGRATIONS)
}

fn sidecar(db: &Db, suffix: &str) -> PathBuf {
    let mut name = db.path().as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn touch(db: &Db) -> Result<(), Error> {
    db.write(|_| Ok::<_, Error>(()))
}

fn mode(path: &Path) -> std::io::Result<u32> {
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o777)
}

#[expect(
    clippy::disallowed_types,
    reason = "open fixture checks whether this process ignores read-only modes (root)"
)]
fn can_open_for_write(path: &Path) -> bool {
    std::fs::OpenOptions::new().write(true).open(path).is_ok()
}

#[test]
fn a_new_database_is_created_owner_only() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = db_in(root.path());
    touch(&db)?;
    assert_eq!(mode(db.path())?, 0o600);
    assert_eq!(mode(&sidecar(&db, "-wal"))?, 0o600);
    assert_eq!(mode(&sidecar(&db, "-shm"))?, 0o600);
    Ok(())
}

#[test]
fn a_database_that_is_a_symlink_is_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let real = db_in(&root.path().join("real"));
    std::fs::create_dir(root.path().join("real"))?;
    touch(&real)?;
    let db = db_in(root.path());
    symlink(real.path(), db.path())?;
    let err = touch(&db).err().ok_or("a symlinked database was opened")?;
    assert!(
        matches!(err, Error::File(cw_fs::Error::Symlink { .. })),
        "{err:?}"
    );
    assert_eq!(err.kind(), Kind::Refused);
    Ok(())
}

#[test]
fn a_sidecar_that_is_a_symlink_is_refused() -> TestResult {
    for suffix in ["-wal", "-shm", "-journal"] {
        let root = tempfile::tempdir()?;
        let db = db_in(root.path());
        touch(&db)?;
        let elsewhere = root.path().join("elsewhere");
        std::fs::write(&elsewhere, b"")?;
        if suffix != "-journal" {
            std::fs::remove_file(sidecar(&db, suffix))?;
        }
        symlink(&elsewhere, sidecar(&db, suffix))?;
        let err = touch(&db).err().ok_or("a symlinked sidecar was opened")?;
        assert!(
            matches!(err, Error::File(cw_fs::Error::Symlink { .. })),
            "{suffix}: {err:?}"
        );
        let err = db.read().err().ok_or("a symlinked sidecar was read")?;
        assert_eq!(err.kind(), Kind::Refused, "{suffix}");
    }
    Ok(())
}

#[test]
fn a_group_or_other_permission_bit_is_refused() -> TestResult {
    for (suffix, bits) in [
        ("", 0o640),
        ("", 0o604),
        ("-wal", 0o620),
        ("-shm", 0o602),
        ("-journal", 0o606),
    ] {
        let root = tempfile::tempdir()?;
        let db = db_in(root.path());
        touch(&db)?;
        let file = sidecar(&db, suffix);
        if suffix == "-journal" {
            std::fs::write(&file, b"")?;
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(bits))?;
        for (name, result) in [
            ("read_strict", db.read_strict().map(drop)),
            ("read_snapshot", db.read_snapshot().map(drop)),
            ("preflight", db.preflight()),
            ("checkpoint_truncate", db.checkpoint_truncate()),
        ] {
            assert!(
                matches!(result, Err(Error::File(cw_fs::Error::Permissions { .. }))),
                "{name} {suffix} {bits:o}: {result:?}"
            );
        }
        let err = touch(&db).err().ok_or("an open file was accepted")?;
        assert!(
            matches!(err, Error::File(cw_fs::Error::Permissions { .. })),
            "{suffix} {bits:o}: {err:?}"
        );
        assert_eq!(err.kind(), Kind::Refused);
        assert_eq!(
            db.read().err().map(|error| error.kind()),
            Some(Kind::Refused)
        );
    }
    Ok(())
}

#[test]
fn a_writer_runs_in_wal_with_full_sync_and_foreign_keys() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = db_in(root.path());
    let (journal, synchronous, foreign_keys) = db.write(|tx| {
        let read = |sql: &str| tx.query_row(sql, [], |row| row.get::<_, String>(0));
        Ok::<_, Box<dyn std::error::Error>>((
            read("PRAGMA journal_mode")?,
            tx.query_row("PRAGMA synchronous", [], |row| row.get::<_, i64>(0))?,
            tx.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0))?,
        ))
    })?;
    assert_eq!(journal.to_ascii_lowercase(), "wal");
    assert_eq!(synchronous, 2, "synchronous is FULL");
    assert_eq!(foreign_keys, 1);
    Ok(())
}

#[test]
fn the_wal_is_kept_after_the_last_connection_closes() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = db_in(root.path());
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (1)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    drop(db.read()?);
    assert!(sidecar(&db, "-wal").exists());
    assert!(sidecar(&db, "-shm").exists());
    Ok(())
}

#[test]
fn a_read_only_main_file_with_sidecars_still_allows_a_strict_read() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = db_in(root.path());
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (42)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    assert!(sidecar(&db, "-wal").exists());
    assert!(sidecar(&db, "-shm").exists());
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o400))?;
    for (name, result) in [
        ("open_writer", db.open_writer().map(drop)),
        ("write", touch(&db)),
        ("checkpoint_truncate", db.checkpoint_truncate()),
    ] {
        let Err(error @ Error::ReadOnly { .. }) = result else {
            return Err(format!("{name}: {result:?}").into());
        };
        assert_eq!(error.kind(), Kind::Refused, "{name}");
        assert!(error.to_string().contains("make the file writable"));
    }
    let reader = db.read_strict()?;
    let value = reader.query_row("SELECT v FROM t", [], |row| row.get::<_, i64>(0))?;
    assert_eq!(value, 42);
    assert!(sidecar(&db, "-wal").exists());
    assert!(sidecar(&db, "-shm").exists());
    Ok(())
}

#[test]
fn a_read_only_main_file_without_sidecars_creates_none_and_allows_write_after_chmod() -> TestResult
{
    let root = tempfile::tempdir()?;
    let db = db_in(root.path());
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (42)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    db.checkpoint_truncate()?;
    std::fs::remove_file(sidecar(&db, "-wal"))?;
    std::fs::remove_file(sidecar(&db, "-shm"))?;
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o400))?;
    let _restore = Restore {
        dir: root.path(),
        file: Some(db.path()),
    };
    if can_open_for_write(db.path()) {
        // The process ignores file modes (root): nothing to exercise.
        return Ok(());
    }
    for (name, result) in [
        ("open_writer", db.open_writer().map(drop)),
        ("write", touch(&db)),
        ("checkpoint_truncate", db.checkpoint_truncate()),
    ] {
        let Err(error @ Error::ReadOnly { .. }) = result else {
            return Err(format!("{name}: {result:?}").into());
        };
        assert_eq!(error.kind(), Kind::Refused, "{name}");
        assert!(!sidecar(&db, "-wal").exists(), "{name} created -wal");
        assert!(!sidecar(&db, "-shm").exists(), "{name} created -shm");
    }
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o600))?;
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (43)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    let reader = db.read()?;
    let total: i64 = reader.query_row("SELECT count(*) FROM t", [], |row| row.get(0))?;
    assert_eq!(total, 2);
    Ok(())
}

#[test]
fn a_read_only_main_file_in_a_read_only_dir_with_wal_and_no_shm_is_read_only() -> TestResult {
    let root = tempfile::tempdir()?;
    let dir = root.path().join("store");
    std::fs::create_dir(&dir)?;
    let db = db_in(&dir);
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (42)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    let conn = db.open_writer()?.into_connection();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.execute("INSERT INTO t VALUES (43)", [])?;
    drop(conn);
    std::fs::remove_file(sidecar(&db, "-shm"))?;
    assert!(std::fs::metadata(sidecar(&db, "-wal"))?.len() > 0);
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o400))?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500))?;
    let _restore = Restore {
        dir: &dir,
        file: Some(db.path()),
    };
    if can_open_for_write(db.path()) {
        // The process ignores file modes (root): nothing to exercise.
        return Ok(());
    }
    for (name, result) in [
        ("open_writer", db.open_writer().map(drop)),
        ("write", touch(&db)),
        ("checkpoint_truncate", db.checkpoint_truncate()),
    ] {
        let Err(error @ Error::ReadOnly { .. }) = result else {
            return Err(format!("{name}: {result:?}").into());
        };
        assert_eq!(error.kind(), Kind::Refused, "{name}");
        assert!(!sidecar(&db, "-shm").exists(), "{name} created -shm");
    }
    Ok(())
}

#[test]
fn a_database_this_process_may_not_open_is_not_blamed_on_its_log() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = db_in(root.path());
    touch(&db)?;
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o000))?;
    for (name, result) in [("read_strict", db.read_strict()), ("read", db.read())] {
        let Err(Error::Sqlite { action, source, .. }) = result else {
            return Err(format!("{name}: {result:?}").into());
        };
        assert_eq!(
            source.sqlite_error_code(),
            Some(ErrorCode::CannotOpen),
            "{name}"
        );
        assert_eq!(action, "open", "{name}");
    }
    Ok(())
}
