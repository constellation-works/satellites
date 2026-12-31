//! Deterministic interleaving checks for `snapshot::once` when sidecars
//! appear between its initial `SHARED` check and its `EXCLUSIVE` upgrade.

use rusqlite::config::DbConfig;
use std::time::Duration;

use crate::connection::deadline::Deadline;
use crate::connection::file::sidecar;
use crate::connection::snapshot::once_with;
use crate::db::Db;
use crate::error::Error;
use crate::migration::Step;

const MIGRATIONS: &[Step] = &[Step::sql("CREATE TABLE t (v INTEGER NOT NULL) STRICT;")];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Prepares a checkpointed WAL store with one committed row and both sidecars
/// removed.
fn checkpointed_without_sidecars(
    root: &tempfile::TempDir,
) -> Result<Db, Box<dyn std::error::Error>> {
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (1)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    db.checkpoint_truncate()?;
    remove_sidecar(&sidecar(db.path(), "-wal"))?;
    remove_sidecar(&sidecar(db.path(), "-shm"))?;
    Ok(db)
}

#[expect(
    clippy::disallowed_methods,
    reason = "snapshot fixture removes sidecars to reach the missing-sidecar lock upgrade path"
)]
fn remove_sidecar(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

#[test]
fn a_snapshot_whose_sidecars_appear_before_exclusive_lock_delegates_to_strict_read() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = checkpointed_without_sidecars(&root)?;
    let path = db.path().to_path_buf();

    let reader = once_with(
        &path,
        MIGRATIONS,
        Deadline::after(Duration::from_secs(5)),
        || {
            let conn = db
                .open_writer()
                .expect("open writer while main holds SHARED")
                .into_connection();
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
                .expect("disable checkpoint on close");
            conn.execute("INSERT INTO t VALUES (2)", [])
                .expect("commit second row into WAL");
            drop(conn);
        },
    )?;

    assert!(!reader.immutable());
    assert_eq!(reader.version(), 1);
    let rows: i64 = reader.query_row("SELECT count(*) FROM t", [], |row| row.get(0))?;
    assert_eq!(rows, 2, "must include the row committed in the new WAL");
    assert!(sidecar(&path, "-wal").exists());
    assert!(sidecar(&path, "-shm").exists());
    Ok(())
}

#[test]
fn a_snapshot_whose_wal_appears_without_shm_reports_missing_shm() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = checkpointed_without_sidecars(&root)?;
    let path = db.path().to_path_buf();

    let err = once_with(
        &path,
        MIGRATIONS,
        Deadline::after(Duration::from_secs(5)),
        || {
            cw_fs::create_new(&sidecar(&path, "-wal"), b"wal-bytes")
                .expect("create nonempty WAL without SHM");
        },
    )
    .err()
    .ok_or("snapshot succeeded with a nonempty WAL and missing -shm")?;

    let Error::WalUnavailable {
        path: reported,
        missing,
        source,
    } = err
    else {
        return Err(format!("expected WalUnavailable, got {err:?}").into());
    };
    assert_eq!(reported, path);
    assert_eq!(missing, vec![sidecar(&path, "-shm")]);
    assert!(source.is_none());
    Ok(())
}
