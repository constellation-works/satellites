//! Migrations through the public API, on temporary roots: which steps run,
//! racing openers, a failing step, the foreign-key guard, and a database a
//! newer build migrated.

#![expect(
    clippy::disallowed_methods,
    reason = "migration fixture: stages raw database files at older schema versions and reads and \
        writes what a migration leaves, to check it on disk"
)]

mod child;

use cw_base::Kind;
use cw_sqlite::rusqlite::Transaction;
use cw_sqlite::rusqlite::ffi;
use cw_sqlite::{Db, Error, Step};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

/// Each step records itself, so a step applied twice shows as two rows.
const STEPS: &[Step] = &[
    Step::sql(
        "CREATE TABLE applied (step INTEGER NOT NULL) STRICT; INSERT INTO applied VALUES (1);",
    ),
    Step::sql("INSERT INTO applied VALUES (2);"),
    Step::sql("INSERT INTO applied VALUES (3);"),
];

/// Set on a child this file starts: the database it opens.
const DB_ENV: &str = "CW_SQLITE_TEST_DB";

/// Set on a racing child: the directory the parent and the children
/// coordinate through.
const RACE_ENV: &str = "CW_SQLITE_TEST_RACE_DIR";

/// What a child prints once it is ready to be told to go.
const READY: &str = "cw-sqlite-test-child-ready";

/// The race's steps: the same as [`STEPS`], but the first holds its write
/// lock until the parent says to go on, so the other child reaches the
/// version check while the step is uncommitted and re-reads it after.
const RACE_STEPS: &[Step] = &[Step::function(hold_step_one), STEPS[1], STEPS[2]];

/// A newer build's steps: [`STEPS`], whose third step holds the write lock
/// until stdin closes.
const NEWER_STEPS: &[Step] = &[STEPS[0], STEPS[1], Step::function(hold_step_three)];

const ENDS_ITS_TRANSACTION: &[Step] = &[
    STEPS[0],
    Step::sql("INSERT INTO applied VALUES (2); COMMIT;"),
];

/// Commits a row and a version of its own, then returns successfully.
const SETS_ITS_VERSION: &[Step] = &[
    STEPS[0],
    Step::sql("INSERT INTO applied VALUES (2); PRAGMA user_version = 2; COMMIT;"),
];

/// Commits a row and a version past the end of its own list, then returns
/// successfully.
const SETS_OUT_OF_RANGE_VERSION: &[Step] = &[
    STEPS[0],
    Step::sql("INSERT INTO applied VALUES (2); PRAGMA user_version = 3; COMMIT;"),
];

const ROLLS_BACK: &[Step] = &[
    STEPS[0],
    Step::sql("INSERT INTO applied VALUES (2); ROLLBACK;"),
];

const COMMITS_THEN_FAILS: &[Step] = &[
    STEPS[0],
    Step::sql("INSERT INTO applied VALUES (2); COMMIT; THIS IS NOT SQL;"),
];

const FAILING: &[Step] = &[STEPS[0], Step::function(fail_after_a_change)];

const FOREIGN_KEYS: &[Step] = &[Step::sql(
    "CREATE TABLE seen (foreign_keys INTEGER NOT NULL) STRICT;
     INSERT INTO seen SELECT foreign_keys FROM pragma_foreign_keys;",
)
.foreign_keys_off()];

/// Multi-step migration with an outside-transaction WAL truncate barrier:
/// V1 inserts a secret, V2 deletes it, V3 truncates `-wal` before advancing,
/// V4 records a post-barrier row.
const BARRIER_SECRET: &str = "forgotten-checkpoint-secret-9876543210";

const BARRIER_STEPS: &[Step] = &[
    Step::sql(
        "CREATE TABLE applied (step INTEGER NOT NULL) STRICT;
         CREATE TABLE secrets (body TEXT NOT NULL) STRICT;
         INSERT INTO applied VALUES (1);
         INSERT INTO secrets VALUES ('forgotten-checkpoint-secret-9876543210');",
    ),
    Step::sql(
        "DELETE FROM secrets;
         INSERT INTO applied VALUES (2);",
    ),
    Step::sql("INSERT INTO applied VALUES (3);").checkpoint_truncate_before(),
    Step::sql("INSERT INTO applied VALUES (4);"),
];

/// Racing across a WAL truncate barrier: step 3 records which process ran it
/// and pauses inside its write transaction until `proceed` appears, so the
/// second process meets the lock at the barrier or write lock and must not
/// run step 3 a second time.
const BARRIER_RACE_STEPS: &[Step] = &[
    BARRIER_STEPS[0],
    BARRIER_STEPS[1],
    Step::function(hold_barrier_step_three).checkpoint_truncate_before(),
    BARRIER_STEPS[3],
];

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn version_and_steps(db: &Db) -> Result<(u32, Vec<i64>), Box<dyn std::error::Error>> {
    let reader = db.read()?;
    let mut statement = reader.prepare("SELECT step FROM applied ORDER BY step")?;
    let steps = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<i64>, _>>()?;
    Ok((reader.version(), steps))
}

fn touch(db: &Db) -> Result<(), Error> {
    db.write(|_| Ok::<_, Error>(()))
}

/// Create the database at `path` at `version`: the first `version` steps.
fn stage(path: &Path, steps: &'static [Step], version: usize) -> Result<(), Error> {
    touch(&Db::new(path, &steps[..version]))
}

#[test]
fn a_fresh_database_runs_every_step() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), STEPS);
    touch(&db)?;
    assert_eq!(version_and_steps(&db)?, (3, vec![1, 2, 3]));
    Ok(())
}

#[test]
fn an_older_database_runs_only_the_later_steps() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, STEPS, 1)?;
    let db = Db::new(&path, STEPS);
    assert_eq!(version_and_steps(&db)?, (1, vec![1]));
    // Mark the staged state: a step run again would add a second 1.
    touch(&db)?;
    assert_eq!(version_and_steps(&db)?, (3, vec![1, 2, 3]));
    Ok(())
}

/// Step 1 for a racing child: apply it, record which process ran it, and
/// wait for the parent's `proceed` file before committing.
fn hold_step_one(tx: &Transaction<'_>) -> cw_sqlite::rusqlite::Result<()> {
    let failed = |failure: Box<dyn std::error::Error + Send + Sync>| {
        cw_sqlite::rusqlite::Error::ToSqlConversionFailure(failure)
    };
    tx.execute_batch(
        "CREATE TABLE applied (step INTEGER NOT NULL) STRICT; INSERT INTO applied VALUES (1);",
    )?;
    let Some(dir) = std::env::var_os(RACE_ENV) else {
        return Ok(());
    };
    let dir = Path::new(&dir);
    let marker = dir.join(format!("step-one-{}", std::process::id()));
    std::fs::write(marker, b"").map_err(|failure| failed(failure.into()))?;
    wait_for_file(&dir.join("proceed")).map_err(|failure| failed(failure.into()))
}

/// Wait until `path` exists, failing at a deadline.
fn wait_for_file(path: &Path) -> Result<(), String> {
    let deadline = Instant::now() + child::READY_WAIT;
    while !path.exists() {
        if Instant::now() > deadline {
            return Err(format!("{} never appeared", path.display()));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// Not a test: the body of each child process
/// [`two_processes_opening_a_new_database_apply_each_step_once`] starts. It
/// says it is ready, waits for the `go` file, then opens the database for a
/// write.
#[test]
#[ignore = "run only as a child of two_processes_opening_a_new_database_apply_each_step_once"]
fn child_opens_the_database_when_told() -> TestResult {
    let (Some(path), Some(dir)) = (std::env::var_os(DB_ENV), std::env::var_os(RACE_ENV)) else {
        return Ok(());
    };
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}")?;
    out.flush()?;
    drop(out);
    wait_for_file(&Path::new(&dir).join("go"))?;
    touch(&Db::new(Path::new(&path), RACE_STEPS).lock_wait(Duration::from_secs(10)))?;
    Ok(())
}

#[test]
fn two_processes_opening_a_new_database_apply_each_step_once() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    let dir = root.path().join("race");
    std::fs::create_dir(&dir)?;
    let env = [(DB_ENV, path.as_os_str()), (RACE_ENV, dir.as_os_str())];
    let children = [
        child::Owned::spawn("child_opens_the_database_when_told", &env)?,
        child::Owned::spawn("child_opens_the_database_when_told", &env)?,
    ];
    let deadline = Instant::now() + child::READY_WAIT;
    for racer in &children {
        racer.wait_for(READY, deadline)?;
    }
    std::fs::write(dir.join("go"), b"")?;
    // One child is inside step 1, holding the write lock; give the other
    // time to read version 0 and wait on the lock, then let the first go on.
    while !std::fs::read_dir(&dir)?.any(|entry| {
        entry.is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with("step-one-"))
    }) {
        if Instant::now() > deadline {
            return Err("neither child reached step 1".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(dir.join("proceed"), b"")?;
    for racer in children {
        assert!(
            racer.finish(Instant::now() + child::READY_WAIT)?,
            "a child failed"
        );
    }
    let ran_step_one = std::fs::read_dir(&dir)?
        .filter(|entry| {
            entry
                .as_ref()
                .is_ok_and(|entry| entry.file_name().to_string_lossy().starts_with("step-one-"))
        })
        .count();
    assert_eq!(ran_step_one, 1, "step 1 ran in both children");
    assert_eq!(
        version_and_steps(&Db::new(&path, STEPS))?,
        (3, vec![1, 2, 3])
    );
    Ok(())
}

fn hold_step_three(tx: &Transaction<'_>) -> cw_sqlite::rusqlite::Result<()> {
    let failed =
        |error: std::io::Error| cw_sqlite::rusqlite::Error::ToSqlConversionFailure(error.into());
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}")
        .and_then(|()| out.flush())
        .map_err(failed)?;
    drop(out);
    child::until_stdin_closes().map_err(failed)?;
    tx.execute_batch("INSERT INTO applied VALUES (3);")
}

/// Not a test: the body of the child process
/// [`a_write_is_refused_when_a_newer_build_migrates_while_it_waits`] starts:
/// a newer build migrating to version 3, holding its lock in step 3.
#[test]
#[ignore = "run only as the child of a_write_is_refused_when_a_newer_build_migrates_while_it_waits"]
fn child_migrates_to_three_until_stdin_closes() -> TestResult {
    let Some(path) = std::env::var_os(DB_ENV) else {
        return Ok(());
    };
    touch(&Db::new(Path::new(&path), NEWER_STEPS).lock_wait(Duration::from_secs(10)))?;
    Ok(())
}

#[test]
fn a_write_is_refused_when_a_newer_build_migrates_while_it_waits() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, STEPS, 2)?;
    let mut newer = child::Owned::spawn(
        "child_migrates_to_three_until_stdin_closes",
        &[(DB_ENV, path.as_os_str())],
    )?;
    newer.wait_for(READY, Instant::now() + child::READY_WAIT)?;
    // The older build opens while version 3 is uncommitted, so it sees 2
    // and waits on the write lock; the newer one commits meanwhile.
    let stdin = newer.take_stdin();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        drop(stdin);
    });
    let mut ran = false;
    let result = Db::new(&path, &STEPS[..2])
        .lock_wait(Duration::from_secs(10))
        .write(|_| {
            ran = true;
            Ok::<_, Error>(())
        });
    release.join().map_err(|_| "the release thread panicked")?;
    assert!(
        newer.finish(Instant::now() + child::READY_WAIT)?,
        "the newer build failed"
    );
    let err = result.err().ok_or("the older build wrote to version 3")?;
    assert_eq!(err.kind(), Kind::Incompatible, "{err:?}");
    assert!(!ran, "the callback ran against a newer schema");
    Ok(())
}

#[test]
fn a_committing_step_fails_its_rows_stay_and_the_runner_records_no_version() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, ENDS_ITS_TRANSACTION, 1)?;
    let db = Db::new(&path, ENDS_ITS_TRANSACTION);
    let err = touch(&db)
        .err()
        .ok_or("a step that committed itself was accepted")?;
    assert!(
        matches!(err, Error::TransactionEnded { step: Some(2), .. }),
        "{err:?}"
    );
    assert_eq!(err.kind(), Kind::Internal);
    assert!(err.to_string().starts_with("migration step 2 on "), "{err}");
    assert_eq!(version_and_steps(&db)?, (1, vec![1, 2]));
    Ok(())
}

#[test]
fn checkpoint_truncate_reports_a_pending_step_that_ends_its_transaction() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, ROLLS_BACK, 1)?;
    let err = Db::new(&path, ROLLS_BACK)
        .checkpoint_truncate()
        .err()
        .ok_or("a pending step that rolled back its transaction was accepted")?;
    assert!(
        matches!(err, Error::TransactionEnded { step: Some(2), .. }),
        "{err:?}"
    );
    Ok(())
}

#[test]
fn what_an_ended_step_leaves_is_what_sqlite_committed() -> TestResult {
    for (steps, left) in [
        (SETS_ITS_VERSION, (2, vec![1, 2])),
        (ROLLS_BACK, (1, vec![1])),
    ] {
        let root = tempfile::tempdir()?;
        let path = root.path().join("store.db");
        stage(&path, steps, 1)?;
        let db = Db::new(&path, steps);
        let err = touch(&db)
            .err()
            .ok_or("a step that ended its transaction was accepted")?;
        assert!(
            matches!(err, Error::TransactionEnded { step: Some(2), .. }),
            "{err:?}"
        );
        assert_eq!(version_and_steps(&db)?, left);
    }
    Ok(())
}

#[test]
fn a_step_that_commits_and_then_fails_keeps_what_it_committed() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, COMMITS_THEN_FAILS, 1)?;
    let db = Db::new(&path, COMMITS_THEN_FAILS);
    let before = schema(&db)?;
    let err = touch(&db).err().ok_or("the failing step succeeded")?;
    assert!(matches!(err, Error::Migration { step: 2, .. }), "{err:?}");
    assert_eq!(version_and_steps(&db)?, (1, vec![1, 2]));
    assert_eq!(schema(&db)?, before);
    Ok(())
}

#[test]
fn a_saved_version_newer_than_the_steps_is_refused_on_the_next_open() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, SETS_OUT_OF_RANGE_VERSION, 1)?;
    let db = Db::new(&path, SETS_OUT_OF_RANGE_VERSION);
    let err = touch(&db)
        .err()
        .ok_or("a step that committed itself was accepted")?;
    assert!(
        matches!(err, Error::TransactionEnded { step: Some(2), .. }),
        "{err:?}"
    );
    let reopened = touch(&db)
        .err()
        .ok_or("a saved version past the steps was accepted")?;
    assert_eq!(reopened.kind(), Kind::Incompatible, "{reopened:?}");
    assert!(
        matches!(
            reopened,
            Error::Incompatible {
                found: 3,
                supported: 2,
                ..
            }
        ),
        "{reopened:?}"
    );
    assert_eq!(
        reopened.to_string(),
        format!(
            "{} has saved schema version 3, but this build supports up to 2; if the database was migrated by a newer build, upgrade this tool; otherwise check how the saved version was set",
            path.display()
        )
    );
    Ok(())
}

fn fail_after_a_change(tx: &Transaction<'_>) -> cw_sqlite::rusqlite::Result<()> {
    tx.execute_batch("CREATE TABLE half (v INTEGER) STRICT; INSERT INTO applied VALUES (2);")?;
    tx.execute_batch("THIS IS NOT SQL")
}

fn schema(db: &Db) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let reader = db.read()?;
    let mut statement = reader.prepare("SELECT sql FROM sqlite_schema ORDER BY name")?;
    let rows = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<String>, _>>()?;
    Ok(rows)
}

#[test]
fn a_failing_step_leaves_the_version_and_the_schema_as_they_were() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, FAILING, 1)?;
    let db = Db::new(&path, FAILING);
    let before = (version_and_steps(&db)?, schema(&db)?);
    let err = touch(&db).err().ok_or("the failing step succeeded")?;
    assert!(matches!(err, Error::Migration { step: 2, .. }), "{err:?}");
    assert_eq!((version_and_steps(&db)?, schema(&db)?), before);
    Ok(())
}

fn fail_with_sqlite_code<const CODE: i32>(_: &Transaction<'_>) -> cw_sqlite::rusqlite::Result<()> {
    Err(cw_sqlite::rusqlite::Error::SqliteFailure(
        ffi::Error::new(CODE),
        None,
    ))
}

#[test]
fn a_failing_step_preserves_sqlite_lock_and_corruption_classifications() -> TestResult {
    const CASES: &[(i32, &[Step])] = &[
        (
            ffi::SQLITE_BUSY,
            &[Step::function(
                fail_with_sqlite_code::<{ ffi::SQLITE_BUSY }>,
            )],
        ),
        (
            ffi::SQLITE_LOCKED,
            &[Step::function(
                fail_with_sqlite_code::<{ ffi::SQLITE_LOCKED }>,
            )],
        ),
        (
            ffi::SQLITE_CORRUPT,
            &[Step::function(
                fail_with_sqlite_code::<{ ffi::SQLITE_CORRUPT }>,
            )],
        ),
        (
            ffi::SQLITE_NOTADB,
            &[Step::function(
                fail_with_sqlite_code::<{ ffi::SQLITE_NOTADB }>,
            )],
        ),
    ];
    for &(code, steps) in CASES {
        let root = tempfile::tempdir()?;
        let db = Db::new(root.path().join("store.db"), steps);
        let err = touch(&db)
            .err()
            .ok_or_else(|| format!("a step returning SQLite code {code} succeeded"))?;
        let source = match (code, err) {
            (ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED, Error::Locked { source, .. })
            | (ffi::SQLITE_CORRUPT | ffi::SQLITE_NOTADB, Error::Corrupt { source, .. }) => source,
            (_, err) => {
                return Err(format!("unexpected error for SQLite code {code}: {err:?}").into());
            }
        };
        assert_eq!(
            source.sqlite_error().map(|error| error.extended_code.get()),
            Some(code)
        );
    }
    Ok(())
}

#[test]
fn a_step_can_run_with_foreign_keys_off_and_they_are_on_again_after() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), FOREIGN_KEYS);
    let (during, after) = db.write(|tx| {
        let during: i64 = tx.query_row("SELECT foreign_keys FROM seen", [], |row| row.get(0))?;
        let after: i64 = tx.query_row("PRAGMA foreign_keys", [], |row| row.get(0))?;
        Ok::<_, Box<dyn std::error::Error>>((during, after))
    })?;
    assert_eq!((during, after), (0, 1));
    Ok(())
}

#[test]
fn a_database_newer_than_the_steps_is_refused_and_left_unchanged() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    stage(&path, STEPS, 3)?;
    let files = |path: &Path| -> std::io::Result<Vec<(Vec<u8>, std::time::SystemTime)>> {
        ["", "-wal"]
            .into_iter()
            .map(|suffix| {
                let mut name = path.as_os_str().to_os_string();
                name.push(suffix);
                Ok((std::fs::read(&name)?, std::fs::metadata(&name)?.modified()?))
            })
            .collect()
    };
    let before = files(&path)?;
    let older = Db::new(&path, &STEPS[..2]);
    let write = touch(&older).err().ok_or("an older build wrote")?;
    assert_eq!(write.kind(), Kind::Incompatible);
    assert!(
        matches!(
            write,
            Error::Incompatible {
                found: 3,
                supported: 2,
                ..
            }
        ),
        "{write:?}"
    );
    let read = older.read().err().ok_or("an older build read")?;
    assert_eq!(read.kind(), Kind::Incompatible);
    assert_eq!(files(&path)?, before);
    Ok(())
}

#[test]
fn a_version_past_the_signed_range_is_newer_for_every_call() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), STEPS);
    touch(&db)?;
    let writer = db.open_writer()?;
    writer.execute_batch("PRAGMA user_version = -2")?;
    writer.checkpoint_truncate()?;
    drop(writer);
    for (name, result) in [
        ("read", db.read().map(drop)),
        ("read_snapshot", db.read_snapshot().map(drop)),
        ("preflight", db.preflight()),
        ("write", touch(&db)),
    ] {
        assert!(
            matches!(
                result,
                Err(Error::Incompatible {
                    found: 0xffff_fffe,
                    ..
                })
            ),
            "{name}: {result:?}"
        );
    }
    Ok(())
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

#[test]
fn multi_step_migration_crosses_wal_truncate_barrier_and_clears_deleted_wal_bytes() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");

    // Stage at V2 with secure_delete enabled: V1 inserted and V2 deleted the
    // secret, leaving the V1 page still present in the persisted `-wal`.
    touch(&Db::new(&path, &BARRIER_STEPS[..2]).secure_delete(true))?;
    let mut wal_path = path.as_os_str().to_os_string();
    wal_path.push("-wal");
    let wal_before = std::fs::read(&wal_path)?;
    assert!(
        contains_bytes(&wal_before, BARRIER_SECRET.as_bytes()),
        "expected secret bytes in -wal before barrier step"
    );

    // Advance across the barrier step (V3) alone: -wal is truncated to 0 bytes
    // before V3 writes, and V3 only writes its tiny row, leaving no secret bytes
    // in either the main DB or -wal.
    let v3_db = Db::new(&path, &BARRIER_STEPS[..3]).secure_delete(true);
    touch(&v3_db)?;
    assert_eq!(version_and_steps(&v3_db)?, (3, vec![1, 2, 3]));
    assert!(
        !contains_bytes(&std::fs::read(&wal_path)?, BARRIER_SECRET.as_bytes()),
        "secret bytes remained in -wal after barrier step"
    );
    assert!(
        !contains_bytes(&std::fs::read(&path)?, BARRIER_SECRET.as_bytes()),
        "secret bytes remained in main DB after barrier step"
    );

    // Continue to V4 across the already-completed barrier.
    let full_db = Db::new(&path, BARRIER_STEPS).secure_delete(true);
    touch(&full_db)?;
    assert_eq!(version_and_steps(&full_db)?, (4, vec![1, 2, 3, 4]));

    // Fresh DB runs all four steps including the barrier cleanly.
    let fresh = Db::new(root.path().join("fresh.db"), BARRIER_STEPS).secure_delete(true);
    touch(&fresh)?;
    assert_eq!(version_and_steps(&fresh)?, (4, vec![1, 2, 3, 4]));

    // A pure completion-marker barrier step (SELECT 1;) leaves -wal at 0 bytes
    // because nothing is written after the truncate checkpoint except the
    // user_version header commit (verify no secret bytes remain after V3).
    const MARKER_STEPS: &[Step] = &[
        BARRIER_STEPS[0],
        BARRIER_STEPS[1],
        Step::sql("SELECT 1;").checkpoint_truncate_before(),
    ];
    let marker_path = root.path().join("marker.db");
    touch(&Db::new(&marker_path, &MARKER_STEPS[..2]).secure_delete(true))?;
    let marker_db = Db::new(&marker_path, MARKER_STEPS).secure_delete(true);
    touch(&marker_db)?;
    assert_eq!(version_and_steps(&marker_db)?, (3, vec![1, 2]));
    let mut marker_wal = marker_path.as_os_str().to_os_string();
    marker_wal.push("-wal");
    assert!(
        !contains_bytes(&std::fs::read(&marker_wal)?, BARRIER_SECRET.as_bytes()),
        "secret bytes remained in marker -wal"
    );
    assert!(
        !contains_bytes(&std::fs::read(&marker_path)?, BARRIER_SECRET.as_bytes()),
        "secret bytes remained in marker main DB"
    );
    Ok(())
}

#[test]
fn migration_wal_truncate_barrier_blocked_by_reader_fails_locked_and_leaves_version() -> TestResult
{
    const WAIT: Duration = Duration::from_millis(200);
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    touch(&Db::new(&path, &BARRIER_STEPS[..2]).secure_delete(true))?;

    // A live reader holds a WAL snapshot at version 2, preventing TRUNCATE.
    let reader = Db::new(&path, &BARRIER_STEPS[..2]).read()?;
    assert_eq!(reader.version(), 2);

    let full_db = Db::new(&path, BARRIER_STEPS)
        .secure_delete(true)
        .lock_wait(WAIT);
    let started = Instant::now();
    let err = touch(&full_db)
        .err()
        .ok_or("barrier migration succeeded while a reader held a snapshot")?;
    let waited = started.elapsed();
    assert!(matches!(err, Error::Locked { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::Busy);
    assert!(waited >= WAIT, "gave up too early after {waited:?}");
    assert!(
        waited < WAIT + Duration::from_secs(3),
        "waited too long: {waited:?}"
    );
    // user_version must remain 2 and step 3 must not have run.
    assert_eq!(
        version_and_steps(&Db::new(&path, BARRIER_STEPS))?,
        (2, vec![1, 2])
    );

    // Once the reader drops mid-wait, the barrier retries and completes V3 and V4.
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(80));
        drop(reader);
    });
    touch(
        &Db::new(&path, BARRIER_STEPS)
            .secure_delete(true)
            .lock_wait(Duration::from_secs(5)),
    )?;
    releaser.join().map_err(|_| "releaser thread panicked")?;
    assert_eq!(
        version_and_steps(&Db::new(&path, BARRIER_STEPS))?,
        (4, vec![1, 2, 3, 4])
    );
    Ok(())
}

#[test]
fn an_opener_at_a_barrier_goes_on_once_another_connection_has_passed_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    let steps = &BARRIER_STEPS[..3];
    touch(&Db::new(&path, &steps[..2]))?;
    // This reader blocks the barrier for as long as the test runs.
    let reader = Db::new(&path, &steps[..2]).read()?;
    let other = Db::new(&path, &steps[..2]).open_writer()?;

    let db = Db::new(&path, steps).lock_wait(Duration::from_secs(20));
    let started = Instant::now();
    std::thread::scope(|scope| -> TestResult {
        let opener = scope.spawn(|| touch(&db));
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !opener.is_finished(),
            "the reader did not block the barrier"
        );
        // Another connection finishes the step meanwhile, which it can only do
        // when the waiting opener does not hold the write lock.
        other.execute_batch(
            "BEGIN IMMEDIATE; INSERT INTO applied VALUES (3); PRAGMA user_version = 3; COMMIT;",
        )?;
        opener.join().map_err(|_| "the opener panicked")??;
        Ok(())
    })?;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "it waited for the reader"
    );
    drop(reader);
    assert_eq!(version_and_steps(&db)?, (3, vec![1, 2, 3]));
    Ok(())
}

#[test]
#[ignore = "run only as the child of \
    migration_wal_truncate_barrier_blocked_by_writer_fails_locked_and_leaves_version"]
fn child_holds_write_at_v2_until_stdin_closes() -> TestResult {
    let Some(path) = std::env::var_os(DB_ENV) else {
        return Ok(());
    };
    let db = Db::new(Path::new(&path), &BARRIER_STEPS[..2]).lock_wait(Duration::from_secs(10));
    let held: Result<(), Box<dyn std::error::Error>> = db.write(|tx| {
        tx.execute("INSERT INTO secrets VALUES ('in-flight')", [])?;
        let mut out = std::io::stdout().lock();
        writeln!(out, "{READY}")?;
        out.flush()?;
        drop(out);
        child::until_stdin_closes()?;
        Err("released without committing".into())
    });
    assert!(held.is_err());
    Ok(())
}

#[test]
fn migration_wal_truncate_barrier_blocked_by_writer_fails_locked_and_leaves_version() -> TestResult
{
    const WAIT: Duration = Duration::from_millis(200);
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    touch(&Db::new(&path, &BARRIER_STEPS[..2]).secure_delete(true))?;

    let writer_child = child::Owned::spawn(
        "child_holds_write_at_v2_until_stdin_closes",
        &[(DB_ENV, path.as_os_str())],
    )?;
    writer_child.wait_for(READY, Instant::now() + child::READY_WAIT)?;

    let started = Instant::now();
    let result = touch(
        &Db::new(&path, BARRIER_STEPS)
            .secure_delete(true)
            .lock_wait(WAIT),
    );
    let waited = started.elapsed();
    assert!(
        writer_child.finish(Instant::now() + child::READY_WAIT)?,
        "child writer failed"
    );

    let err = result
        .err()
        .ok_or("barrier migration succeeded while another writer held a write lock")?;
    assert!(matches!(err, Error::Locked { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::Busy);
    assert!(waited >= WAIT, "gave up too early after {waited:?}");
    assert!(
        waited < WAIT + Duration::from_secs(3),
        "waited too long: {waited:?}"
    );
    assert_eq!(
        version_and_steps(&Db::new(&path, BARRIER_STEPS))?,
        (2, vec![1, 2])
    );
    Ok(())
}

fn hold_barrier_step_three(tx: &Transaction<'_>) -> cw_sqlite::rusqlite::Result<()> {
    let failed = |failure: Box<dyn std::error::Error + Send + Sync>| {
        cw_sqlite::rusqlite::Error::ToSqlConversionFailure(failure)
    };
    tx.execute_batch("INSERT INTO applied VALUES (3);")?;
    let Some(dir) = std::env::var_os(RACE_ENV) else {
        return Ok(());
    };
    let dir = Path::new(&dir);
    let marker = dir.join(format!("step-three-{}", std::process::id()));
    std::fs::write(marker, b"").map_err(|failure| failed(failure.into()))?;
    wait_for_file(&dir.join("proceed")).map_err(|failure| failed(failure.into()))
}

#[test]
#[ignore = "run only as a child of \
    two_processes_racing_across_wal_truncate_barrier_apply_step_once"]
fn child_races_across_barrier() -> TestResult {
    let (Some(path), Some(dir)) = (std::env::var_os(DB_ENV), std::env::var_os(RACE_ENV)) else {
        return Ok(());
    };
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}")?;
    out.flush()?;
    drop(out);
    wait_for_file(&Path::new(&dir).join("go"))?;
    touch(&Db::new(Path::new(&path), BARRIER_RACE_STEPS).lock_wait(Duration::from_secs(10)))?;
    Ok(())
}

#[test]
fn two_processes_racing_across_wal_truncate_barrier_apply_step_once() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    touch(&Db::new(&path, &BARRIER_STEPS[..2]).secure_delete(true))?;
    let dir = root.path().join("barrier-race");
    std::fs::create_dir(&dir)?;
    let env = [(DB_ENV, path.as_os_str()), (RACE_ENV, dir.as_os_str())];
    let children = [
        child::Owned::spawn("child_races_across_barrier", &env)?,
        child::Owned::spawn("child_races_across_barrier", &env)?,
    ];
    let deadline = Instant::now() + child::READY_WAIT;
    for racer in &children {
        racer.wait_for(READY, deadline)?;
    }
    std::fs::write(dir.join("go"), b"")?;
    while !std::fs::read_dir(&dir)?.any(|entry| {
        entry.is_ok_and(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("step-three-")
        })
    }) {
        if Instant::now() > deadline {
            return Err("neither child reached barrier step 3".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(150));
    std::fs::write(dir.join("proceed"), b"")?;
    for racer in children {
        assert!(
            racer.finish(Instant::now() + child::READY_WAIT)?,
            "a barrier-racing child failed"
        );
    }
    let ran_step_three = std::fs::read_dir(&dir)?
        .filter(|entry| {
            entry.as_ref().is_ok_and(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("step-three-")
            })
        })
        .count();
    assert_eq!(ran_step_three, 1, "barrier step 3 ran in both children");
    assert_eq!(
        version_and_steps(&Db::new(&path, BARRIER_STEPS))?,
        (4, vec![1, 2, 3, 4])
    );
    Ok(())
}
