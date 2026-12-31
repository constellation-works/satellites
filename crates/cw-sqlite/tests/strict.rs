//! The strict read through the public API, on temporary roots, in
//! directories this process can write: it creates, rebuilds and changes no
//! file, refuses a database whose write-ahead log files are missing or need
//! recovery, and leaves a writer later in the same process to the rules the
//! docs state.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "strict fixture: copies and chmods raw database and sidecar files, and opens one \
        directly, to check what a strict read leaves alone"
)]
#![expect(
    clippy::disallowed_types,
    reason = "strict fixture: opens a raw database file directly, to check the bytes a strict read \
        leaves alone"
)]

mod child;

use cw_base::Kind;
use cw_sqlite::rusqlite::ErrorCode;
use cw_sqlite::rusqlite::config::DbConfig;
use cw_sqlite::{Db, Error, Reader, Step};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const MIGRATIONS: &[Step] = &[Step::sql("CREATE TABLE t (v INTEGER NOT NULL) STRICT;")];

/// The size of a page of the databases the crate makes.
const PAGE: usize = 4096;

/// Set on a child this file starts: the database it opens.
const DB_ENV: &str = "CW_SQLITE_STRICT_DB";

/// What the child prints once its writer has committed a row.
const READY: &str = "cw-sqlite-strict-child-ready";

/// Makes a directory writable again, so that its temporary root can go.
struct Restore<'a>(&'a Path);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(self.0, std::fs::Permissions::from_mode(0o700));
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Boxed = Box<dyn std::error::Error>;

fn insert(db: &Db, value: i64) -> Result<(), Boxed> {
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (?1)", [value])?;
        Ok(())
    })
}

fn count(reader: &Reader) -> Result<i64, Boxed> {
    Ok(reader.query_row("SELECT count(*) FROM t", [], |row| row.get(0))?)
}

fn sidecar(db: &Db, suffix: &str) -> PathBuf {
    let mut name = db.path().as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Every entry in `dir` with its bytes and modification time.
fn snapshot(dir: &Path) -> std::io::Result<Vec<(String, Vec<u8>, SystemTime)>> {
    let mut entries = std::fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            Ok((
                entry.file_name().to_string_lossy().into_owned(),
                std::fs::read(entry.path())?,
                entry.metadata()?.modified()?,
            ))
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

/// Commit `v` and close every connection with the rows still in the `-wal`:
/// the state a database is in when its last connection dies, or closes
/// without a checkpoint. Both `-wal` and `-shm` stay.
fn commit_and_leave_wal(db: &Db, value: i64) -> TestResult {
    let conn = db.open_writer()?.into_connection();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.execute("INSERT INTO t VALUES (?1)", [value])?;
    drop(conn);
    Ok(())
}

/// Every name in `dir`.
fn names(dir: &Path) -> std::io::Result<Vec<String>> {
    let mut names = std::fs::read_dir(dir)?
        .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    Ok(names)
}

#[test]
fn a_strict_read_creates_and_changes_no_file() -> TestResult {
    // The files as a normal close leaves them, and as a close without a
    // checkpoint does, with committed rows only in the `-wal`.
    for leave_rows_in_wal in [false, true] {
        let root = tempfile::tempdir()?;
        let db = Db::new(root.path().join("store.db"), MIGRATIONS);
        insert(&db, 1)?;
        if leave_rows_in_wal {
            commit_and_leave_wal(&db, 2)?;
        }
        let rows = if leave_rows_in_wal { 2 } else { 1 };
        let before = snapshot(root.path())?;
        assert_eq!(
            names(root.path())?,
            ["store.db", "store.db-shm", "store.db-wal"]
        );

        let reader = db.read_strict()?;
        assert_eq!(count(&reader)?, rows, "committed rows are read");
        assert!(!reader.immutable());
        assert_eq!(reader.version(), 1);
        assert!(reader.execute("INSERT INTO t VALUES (9)", []).is_err());
        drop(reader);

        // Bytes, sizes, modification times and the names in the directory.
        assert_eq!(
            snapshot(root.path())?,
            before,
            "wal rows: {leave_rows_in_wal}"
        );
    }
    Ok(())
}

#[test]
fn a_strict_read_beside_a_live_writer_in_another_process_changes_no_file() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let env = [(DB_ENV, db.path().as_os_str())];
    let writer = child::Owned::spawn("child_holds_a_writer", &env)?;
    writer.wait_for(READY, Instant::now() + child::READY_WAIT)?;
    let before = snapshot(root.path())?;

    let reader = db.read_strict()?;
    assert_eq!(count(&reader)?, 2, "the writer's committed row is read");
    drop(reader);

    assert_eq!(snapshot(root.path())?, before);
    assert_eq!(count(&db.read_snapshot()?)?, 2);
    assert_eq!(snapshot(root.path())?, before);
    assert!(writer.finish(Instant::now() + Duration::from_secs(10))?);
    Ok(())
}

#[test]
fn a_strict_read_with_a_missing_wal_or_shm_is_refused_and_creates_nothing() -> TestResult {
    for missing in [&["-wal"][..], &["-shm"], &["-wal", "-shm"]] {
        let root = tempfile::tempdir()?;
        let db = Db::new(root.path().join("store.db"), MIGRATIONS);
        insert(&db, 1)?;
        // Committed rows only in the `-wal`: the main file alone is stale.
        commit_and_leave_wal(&db, 2)?;
        for suffix in missing {
            std::fs::remove_file(sidecar(&db, suffix))?;
        }
        let before = snapshot(root.path())?;

        let err = db.read_strict().err().ok_or("a strict read was served")?;
        let Error::WalUnavailable {
            path,
            missing: gone,
            source,
            ..
        } = &err
        else {
            return Err(format!("{missing:?}: {err:?}").into());
        };
        assert_eq!(path, db.path());
        let expected: Vec<PathBuf> = missing
            .iter()
            .map(|sidecar_name| sidecar(&db, sidecar_name))
            .collect();
        assert_eq!(gone, &expected);
        assert!(source.is_none());
        assert_eq!(err.kind(), Kind::Refused);
        let message = err.to_string();
        assert!(
            message.contains(&db.path().display().to_string()),
            "{message}"
        );
        assert!(message.contains("missing or need recovery"), "{message}");

        // Nothing was created or changed.
        assert_eq!(snapshot(root.path())?, before, "{missing:?}");

        // An ordinary read creates the files, after which the strict read works.
        let ordinary = db.read()?;
        drop(ordinary);
        assert!(sidecar(&db, "-wal").exists() && sidecar(&db, "-shm").exists());
        assert!(count(&db.read_strict()?)? >= 1, "{missing:?}");
    }
    Ok(())
}

#[test]
fn a_strict_read_names_a_missing_sidecar_beside_the_path_it_was_given() -> TestResult {
    // The directory is reached through a link, so the database is inspected
    // at its real path; the refusal still names the path the caller gave.
    // This holds on every Unix host, not only where the temp root is a link.
    let root = tempfile::tempdir()?;
    std::fs::create_dir(root.path().join("real"))?;
    std::os::unix::fs::symlink(root.path().join("real"), root.path().join("link"))?;
    let db = Db::new(root.path().join("link").join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    commit_and_leave_wal(&db, 2)?;
    std::fs::remove_file(sidecar(&db, "-wal"))?;

    let err = db.read_strict().err().ok_or("a strict read was served")?;
    let Error::WalUnavailable { path, missing, .. } = &err else {
        return Err(format!("{err:?}").into());
    };
    assert_eq!(path, db.path());
    assert_eq!(missing, &[sidecar(&db, "-wal")]);
    Ok(())
}

#[test]
fn a_strict_read_of_a_database_that_does_not_exist_or_holds_nothing_is_missing() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    let err = db
        .read_strict()
        .err()
        .ok_or("a missing database was read")?;
    assert!(matches!(err, Error::Missing { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::NotFound);
    assert!(names(root.path())?.is_empty());

    // What a first writer has made before its first step commits.
    std::fs::write(db.path(), b"")?;
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o600))?;
    let err = db.read_strict().err().ok_or("an empty database was read")?;
    assert!(matches!(err, Error::Missing { .. }), "{err:?}");
    assert_eq!(names(root.path())?, ["store.db"]);
    Ok(())
}

/// A store of several pages: the bytes of its main file with the rows still
/// in the log, those of its log, and those of its main file once a checkpoint
/// has copied every page.
fn grown_store() -> Result<[Vec<u8>; 3], Boxed> {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 0)?;
    db.checkpoint_truncate()?;
    let conn = db.open_writer()?.into_connection();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.execute(
        "WITH RECURSIVE n (v) AS (SELECT 1 UNION ALL SELECT v + 1 FROM n WHERE v < 5000)
         INSERT INTO t SELECT v FROM n",
        [],
    )?;
    drop(conn);
    let before = std::fs::read(db.path())?;
    let log = std::fs::read(sidecar(&db, "-wal"))?;
    db.checkpoint_truncate()?;
    let after = std::fs::read(db.path())?;
    assert!(after.len() > before.len() + 4 * PAGE, "{}", after.len());
    Ok([before, log, after])
}

/// A store in `dir` made of these files, by suffix.
fn store_of(dir: &Path, files: &[(&str, &[u8])]) -> std::io::Result<Db> {
    let db = Db::new(dir.join("store.db"), MIGRATIONS);
    for (suffix, bytes) in files {
        let path = sidecar(&db, suffix);
        std::fs::write(&path, bytes)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(db)
}

/// What a strict read of these files answers, checked to leave them as they are.
fn strict_answer(files: &[(&str, &[u8])]) -> Result<Option<Error>, Boxed> {
    let root = tempfile::tempdir()?;
    let db = store_of(root.path(), files)?;
    let before = snapshot(root.path())?;
    let answer = db.read_strict().err();
    assert_eq!(snapshot(root.path())?, before);
    Ok(answer)
}

#[test]
fn a_strict_read_says_that_a_damaged_file_is_damaged_when_its_log_is_gone() -> TestResult {
    let [_, _, whole] = grown_store()?;
    let mut renamed = whole.clone();
    renamed[0] = b'X';
    let mut damaged: Vec<(String, Vec<u8>)> = vec![
        ("two bytes".into(), b"no".to_vec()),
        ("text".into(), b"not a database\n".repeat(400)),
        ("zeros".into(), vec![0; PAGE]),
        ("another first byte".into(), renamed),
    ];
    for cut in [2, 50, 100, 512, PAGE, PAGE + 1000, whole.len() - PAGE] {
        damaged.push((format!("cut at {cut}"), whole[..cut].to_vec()));
    }
    let shm: (&str, &[u8]) = ("-shm", &[]);
    let wal: (&str, &[u8]) = ("-wal", &[]);
    for (what, bytes) in &damaged {
        for beside in [&[][..], &[wal], &[shm]] {
            let files = [&[("", bytes.as_slice())], beside].concat();
            let answer = strict_answer(&files)?;
            let Some(err @ Error::Corrupt { .. }) = &answer else {
                return Err(format!("{what}, beside {beside:?}: {answer:?}").into());
            };
            assert_eq!(err.kind(), Kind::Corrupt);
        }
    }

    // A sound file is still one whose log is gone.
    let answer = strict_answer(&[("", &whole)])?;
    assert!(
        matches!(answer, Some(Error::WalUnavailable { .. })),
        "{answer:?}"
    );
    Ok(())
}

#[test]
fn missing_sidecar_probe_does_not_certify_table_pages() -> TestResult {
    let [_, _, whole] = grown_store()?;
    let root = tempfile::tempdir()?;
    let db = store_of(root.path(), &[("", &whole)])?;
    let reader = db.read()?;
    let page: u32 = reader.query_row(
        "SELECT rootpage FROM sqlite_schema WHERE name = 't'",
        [],
        |row| row.get(0),
    )?;
    assert!(page > 1);
    drop(reader);

    // The schema b-tree lives on page one, after the database header.
    let mut schema_damage = whole.clone();
    schema_damage[100] = 0;
    let answer = strict_answer(&[("", &schema_damage)])?;
    assert!(matches!(answer, Some(Error::Corrupt { .. })), "{answer:?}");

    // Only the table root page is damaged; the schema remains readable.
    let mut table_damage = whole;
    table_damage[usize::try_from(page - 1)? * PAGE] = 0;
    let root = tempfile::tempdir()?;
    let db = store_of(root.path(), &[("", &table_damage)])?;
    let before = snapshot(root.path())?;
    let answer = db.read_strict().err();
    assert!(
        matches!(answer, Some(Error::WalUnavailable { .. })),
        "{answer:?}"
    );
    assert_eq!(snapshot(root.path())?, before);
    let reader = db.read()?;
    let error = reader.query_row("SELECT count(*) FROM t", [], |row| row.get::<_, i64>(0));
    assert_eq!(
        error.unwrap_err().sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt)
    );
    Ok(())
}

#[test]
fn a_strict_read_never_calls_a_store_corrupt_that_the_files_beside_it_complete() -> TestResult {
    let [before, log, after] = grown_store()?;
    // A process that died while a checkpoint copied the pages, one by one.
    for pages in 0..=after.len() / PAGE {
        let copied = pages * PAGE;
        let mut main = after[..copied].to_vec();
        main.extend(before.get(copied..).unwrap_or_default());
        let answer = strict_answer(&[("", &main), ("-wal", &log)])?;
        assert!(
            matches!(answer, Some(Error::WalUnavailable { .. })),
            "{pages} pages copied: {answer:?}"
        );
        // It is sound: an ordinary read sees every row.
        let root = tempfile::tempdir()?;
        let db = store_of(root.path(), &[("", &main), ("-wal", &log)])?;
        assert_eq!(count(&db.read()?)?, 5001, "{pages} pages copied");
    }
    // A journal may put back any page of the main file.
    let answer = strict_answer(&[("", &after[..PAGE]), ("-journal", b"journal")])?;
    assert!(
        matches!(answer, Some(Error::WalUnavailable { .. })),
        "{answer:?}"
    );
    // No log makes a database of a file that is none.
    let answer = strict_answer(&[("", &[b'x'; PAGE]), ("-wal", &log)])?;
    assert!(matches!(answer, Some(Error::Corrupt { .. })), "{answer:?}");
    Ok(())
}

#[test]
fn a_strict_read_that_sqlite_cannot_open_without_recovery_is_refused() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let wal = sidecar(&db, "-wal");
    std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o000))?;
    if std::fs::File::open(&wal).is_ok() {
        // The process ignores file modes (root): nothing to exercise.
        return Ok(());
    }
    let before = names(root.path())?;

    let err = db.read_strict().err().ok_or("a strict read was served")?;
    std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o600))?;
    let Error::WalUnavailable {
        missing, source, ..
    } = &err
    else {
        return Err(format!("{err:?}").into());
    };
    assert!(missing.is_empty());
    assert!(source.is_some(), "SQLite's error is the source");
    assert_eq!(err.kind(), Kind::Refused);
    assert_eq!(names(root.path())?, before);
    Ok(())
}

#[test]
fn a_strict_read_does_not_fall_back_to_the_main_file_in_a_read_only_directory() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let copy_dir = root.path().join("copy");
    std::fs::create_dir(&copy_dir)?;
    let copy = Db::new(copy_dir.join("store.db"), MIGRATIONS);
    std::fs::copy(db.path(), copy.path())?;
    std::fs::set_permissions(&copy_dir, std::fs::Permissions::from_mode(0o500))?;
    let _restore = Restore(&copy_dir);

    // `read` opens the copy `immutable=1`; `read_strict` trusts no file alone.
    assert!(copy.read()?.immutable());
    let err = copy
        .read_strict()
        .err()
        .ok_or("the copy was read strictly")?;
    assert!(matches!(err, Error::WalUnavailable { .. }), "{err:?}");
    Ok(())
}

#[test]
fn a_newer_schema_is_refused_by_a_strict_read() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let older = Db::new(db.path(), &[]);
    let err = older.read_strict().err().ok_or("a newer schema was read")?;
    assert!(matches!(err, Error::Incompatible { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::Incompatible);
    Ok(())
}

#[test]
fn a_writer_in_the_same_process_is_refused_while_a_strict_reader_holds_the_index() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let reader = db.read_strict()?;

    // The index was mapped read-only first, so the write lock is refused,
    // through `write` and through a writer handle alike.
    let err = insert(&db, 2).err().ok_or("a write was committed")?;
    let Some(Error::Sqlite { source, .. }) = err.downcast_ref::<Error>() else {
        return Err(format!("{err:?}").into());
    };
    assert_eq!(source.sqlite_error_code(), Some(ErrorCode::ReadOnly));
    let writer = db.open_writer()?;
    assert!(writer.execute("INSERT INTO t VALUES (3)", []).is_err());
    drop(writer);
    assert_eq!(count(&reader)?, 1, "the reader is unaffected");
    drop(reader);

    // The index is mapped again, writable, once the process's last
    // connection to the database closed.
    insert(&db, 4)?;
    assert_eq!(count(&db.read()?)?, 2, "only the later write committed");
    Ok(())
}

#[test]
fn a_writer_before_a_strict_reader_in_the_same_process_keeps_the_index_writable() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let writer = db.open_writer()?;
    let reader = db.read_strict()?;
    writer.execute("INSERT INTO t VALUES (2)", [])?;
    assert_eq!(count(&reader)?, 1, "the reader keeps its snapshot");
    drop(reader);
    insert(&db, 3)?;
    drop(writer);
    assert_eq!(count(&db.read()?)?, 3);
    Ok(())
}

/// Not a test: the body of the child process
/// [`a_strict_read_beside_a_live_writer_in_another_process_changes_no_file`]
/// starts. It opens a writer, commits a row, says so, and holds the writer
/// until its stdin closes.
#[test]
#[ignore = "run only as a child of \
    a_strict_read_beside_a_live_writer_in_another_process_changes_no_file"]
fn child_holds_a_writer() -> TestResult {
    use std::io::Write as _;
    let Some(path) = std::env::var_os(DB_ENV) else {
        return Ok(());
    };
    let writer = Db::new(Path::new(&path), MIGRATIONS).open_writer()?;
    writer.execute("INSERT INTO t VALUES (7)", [])?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}")?;
    out.flush()?;
    drop(out);
    child::until_stdin_closes()?;
    drop(writer);
    Ok(())
}

#[test]
fn checkpointed_snapshots_are_private_and_stable_across_a_later_write() -> TestResult {
    for missing in [&["-wal", "-shm"][..], &["-wal"], &["-shm"]] {
        let root = tempfile::tempdir()?;
        let db = Db::new(root.path().join("store.db"), MIGRATIONS);
        insert(&db, 1)?;
        db.checkpoint_truncate()?;
        for suffix in missing {
            std::fs::remove_file(sidecar(&db, suffix))?;
        }
        let before = snapshot(root.path())?;
        let reader = db.read_snapshot()?;
        assert_eq!(reader.version(), 1);
        assert!(!reader.immutable());
        assert_eq!(count(&reader)?, 1);
        assert!(reader.execute("INSERT INTO t VALUES (7)", []).is_err());
        assert_eq!(snapshot(root.path())?, before);
        let older = Db::new(db.path(), &[]);
        assert!(matches!(
            older.read_snapshot(),
            Err(Error::Incompatible { .. })
        ));
        assert_eq!(snapshot(root.path())?, before);
        insert(&db, 2)?;
        assert_eq!(count(&reader)?, 1);
        assert_eq!(count(&db.read_snapshot()?)?, 2);
    }
    Ok(())
}

#[test]
fn a_snapshot_never_substitutes_main_for_committed_wal_pages() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    commit_and_leave_wal(&db, 2)?;
    let before = snapshot(root.path())?;
    assert_eq!(count(&db.read_snapshot()?)?, 2);
    assert_eq!(snapshot(root.path())?, before);
    std::fs::remove_file(sidecar(&db, "-shm"))?;
    let before = snapshot(root.path())?;
    let err = db
        .read_snapshot()
        .err()
        .ok_or("a snapshot was served with a nonempty WAL and missing -shm")?;
    let Error::WalUnavailable {
        path,
        missing,
        source,
        ..
    } = err
    else {
        return Err(format!("expected WalUnavailable, got {err:?}").into());
    };
    assert_eq!(path, db.path());
    assert_eq!(missing, vec![sidecar(&db, "-shm")]);
    assert!(source.is_none());
    assert_eq!(snapshot(root.path())?, before);
    Ok(())
}

#[test]
fn snapshots_refuse_missing_files_rollback_journals_and_unsafe_paths() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    assert!(matches!(db.read_snapshot(), Err(Error::Missing { .. })));
    assert!(names(root.path())?.is_empty());
    insert(&db, 1)?;
    db.checkpoint_truncate()?;
    std::fs::remove_file(sidecar(&db, "-shm"))?;
    std::fs::remove_file(sidecar(&db, "-wal"))?;
    let journal = sidecar(&db, "-journal");
    cw_fs::create_new(&journal, b"recovery")?;
    let before = snapshot(root.path())?;
    let refused = db.read_snapshot();
    assert!(matches!(refused, Err(Error::RollbackJournal { .. })));
    assert_eq!(refused.err().map(|error| error.kind()), Some(Kind::Refused));
    assert_eq!(snapshot(root.path())?, before);
    std::fs::remove_file(journal)?;
    for suffix in ["-wal", "-shm"] {
        let link = sidecar(&db, suffix);
        std::os::unix::fs::symlink(db.path(), &link)?;
        assert!(matches!(db.read_snapshot(), Err(Error::File(_))));
        std::fs::remove_file(link)?;
    }
    std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(0o644))?;
    assert!(matches!(db.read_snapshot(), Err(Error::File(_))));
    Ok(())
}

/// The file's mode, the directory's, and whether a snapshot can be taken with
/// both sidecars missing: it needs a lock that a read-only file cannot give.
#[test]
fn a_snapshot_without_sidecars_needs_a_file_this_process_may_write() -> TestResult {
    for (file, directory, taken) in [
        (0o600, 0o700, true),
        (0o600, 0o500, true),
        (0o400, 0o700, false),
        (0o400, 0o500, false),
    ] {
        let case = format!("file {file:o} in a directory {directory:o}");
        let root = tempfile::tempdir()?;
        let dir = root.path().join("store");
        std::fs::create_dir(&dir)?;
        let db = Db::new(dir.join("store.db"), MIGRATIONS);
        insert(&db, 1)?;
        db.checkpoint_truncate()?;
        for suffix in ["-wal", "-shm"] {
            std::fs::remove_file(sidecar(&db, suffix))?;
        }
        std::fs::set_permissions(db.path(), std::fs::Permissions::from_mode(file))?;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(directory))?;
        let _restore = Restore(&dir);
        let before = snapshot(&dir)?;
        match db.read_snapshot() {
            Ok(reader) => {
                assert!(taken, "{case}");
                assert_eq!(count(&reader)?, 1, "{case}");
            }
            Err(error) => {
                assert!(!taken, "{case}: {error:?}");
                assert!(matches!(error, Error::ReadOnly { .. }), "{case}: {error:?}");
                assert_eq!(error.kind(), Kind::Refused, "{case}");
            }
        }
        assert_eq!(snapshot(&dir)?, before, "{case}");
        let strict = db
            .read_strict()
            .err()
            .ok_or("a strict read was served without sidecars")?;
        assert!(
            matches!(strict, Error::WalUnavailable { .. }),
            "{case}: {strict:?}"
        );
        assert_eq!(strict.kind(), Kind::Refused, "{case}");
        assert_eq!(snapshot(&dir)?, before, "{case}: strict read changed files");
        // What the error's text advises.
        assert_eq!(count(&db.read()?)?, 1, "{case}");
    }
    Ok(())
}

#[test]
fn snapshot_copy_respects_another_connections_lock() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS).lock_wait(Duration::ZERO);
    cw_fs::create_new(db.path(), &[])?;
    let other = cw_sqlite::rusqlite::Connection::open(db.path())?;
    other.execute_batch("CREATE TABLE t(v); BEGIN; SELECT * FROM t")?;
    // A shared SQLite lock allows the initial inspection, but excludes the
    // upgrade. Reading the main file without a lock would wrongly succeed.
    let before = snapshot(root.path())?;
    assert!(matches!(db.read_snapshot(), Err(Error::Locked { .. })));
    assert_eq!(snapshot(root.path())?, before);
    other.execute_batch("COMMIT")?;
    assert_eq!(count(&db.read_snapshot()?)?, 0);
    Ok(())
}
