//! Interrupted migrations through the public API: a process stopped inside a
//! step or at a random moment, alone or beside another that migrates the
//! same database, and a log a crash cut short. What is left is always the
//! state before or after a step, and the next open finishes the list.
//!
//! The random moments come from a fixed seed, which a failure names with its
//! round. To search further, change the seed or the counts and run again.

#![expect(
    clippy::disallowed_methods,
    reason = "crash fixture: copies the files a crash would leave, and damages the copy"
)]

mod child;

use cw_sqlite::rusqlite::{self, Connection, Transaction};
use cw_sqlite::{Db, Error, Step};
use proptest::prelude::{ProptestConfig, any};
use proptest::sample::Index;
use proptest::test_runner::{RngSeed, TestCaseError};
use proptest::{prop_assert, prop_assert_eq, proptest};
use std::ffi::OsStr;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const SEED: u64 = 0x39109;

/// Set on a child this file starts: the database it migrates.
const DB_ENV: &str = "CW_SQLITE_TEST_DB";

/// Set on a child that stops inside a step: `<step>:<point>`.
const STOP_ENV: &str = "CW_SQLITE_TEST_STOP";

/// What a child prints before it opens the database.
const STARTED: &str = "cw-sqlite-test-child-started";

/// What a child prints when it has reached its place.
const READY: &str = "cw-sqlite-test-child-ready";

/// How long a test waits for a child to finish.
const FINISH_WAIT: Duration = Duration::from_secs(60);

/// The places inside a step where a child can stop: before its first
/// statement, between two, and after its last.
const POINTS: u32 = 4;

/// How many rows each step adds, a third at a time between two points.
const ROWS: i64 = 30;

const STEPS: &[Step] = &[
    Step::function(step_one),
    Step::function(step_two),
    Step::function(step_three).foreign_keys_off(),
    Step::function(step_four).checkpoint_truncate_before(),
];

type Boxed = Box<dyn std::error::Error>;

type TestResult = Result<(), Boxed>;

fn step_one(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch("CREATE TABLE done (step INTEGER NOT NULL, note TEXT NOT NULL) STRICT;")?;
    fill(tx, 1)
}

fn step_two(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch("CREATE INDEX done_step ON done (step);")?;
    fill(tx, 2)
}

fn step_three(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "CREATE TABLE rebuilt (step INTEGER NOT NULL, note TEXT NOT NULL) STRICT;
         INSERT INTO rebuilt SELECT step, note FROM done;
         DROP TABLE done;
         ALTER TABLE rebuilt RENAME TO done;",
    )?;
    fill(tx, 3)
}

fn step_four(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    fill(tx, 4)
}

/// Add the rows of `step`, stopping at a point when this process was told to.
fn fill(tx: &Transaction<'_>, step: u32) -> rusqlite::Result<()> {
    stop_at(step, 0);
    for point in 1..POINTS {
        for _ in 0..ROWS / i64::from(POINTS - 1) {
            tx.execute(
                "INSERT INTO done VALUES (?1, ?2)",
                (step, "note ".repeat(200)),
            )?;
        }
        stop_at(step, point);
    }
    Ok(())
}

fn say(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

/// Say so and wait to be killed, when this is where the process stops.
fn stop_at(step: u32, point: u32) {
    if std::env::var(STOP_ENV).is_ok_and(|place| place == format!("{step}:{point}")) {
        say(READY);
        let _ = child::until_stdin_closes();
    }
}

fn db_at(path: &Path) -> Db {
    Db::new(path, STEPS).lock_wait(FINISH_WAIT)
}

/// The version and the rows each step left, which must be all the rows of
/// the steps up to that version and none of a later one.
fn whole_steps(conn: &Connection) -> Result<u32, String> {
    let read = || -> rusqlite::Result<(u32, Vec<(u32, i64)>)> {
        let version = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version == 0 {
            let tables =
                conn.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
            return Ok((version, vec![(0, tables)]));
        }
        let rows = conn
            .prepare("SELECT step, count(*) FROM done GROUP BY step ORDER BY step")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok((version, rows))
    };
    let (version, rows) = read().map_err(|error| error.to_string())?;
    let expected: Vec<(u32, i64)> = if version == 0 {
        vec![(0, 0)]
    } else {
        (1..=version).map(|step| (step, ROWS)).collect()
    };
    if rows == expected {
        Ok(version)
    } else {
        Err(format!("version {version} with rows {rows:?}"))
    }
}

/// The version a reader sees, zero when nothing is there yet, checked to be
/// the state between two steps.
fn version_left(path: &Path) -> Result<u32, String> {
    match db_at(path).read() {
        Ok(reader) => whole_steps(&reader),
        Err(Error::Missing { .. }) => Ok(0),
        // Stopped in the switch to WAL, before the first step: a reader cannot
        // play the journal back, the next write does.
        Err(Error::Sqlite { source, .. })
            if source.sqlite_error().is_some_and(|error| {
                error.extended_code.get() == rusqlite::ffi::SQLITE_READONLY_ROLLBACK
            }) =>
        {
            Ok(0)
        }
        Err(error) => Err(format!("a reader after the crash: {error:?}")),
    }
}

/// Open for writing, as the next run of the program does, and check that
/// every step ran once and the database is sound.
fn finish_the_list(path: &Path) -> Result<(), String> {
    let writer = db_at(path)
        .open_writer()
        .map_err(|error| format!("the next open: {error:?}"))?;
    let version = whole_steps(&writer)?;
    drop(writer);
    if usize::try_from(version) != Ok(STEPS.len()) {
        return Err(format!("the next open stopped at version {version}"));
    }
    db_at(path).check().map_err(|error| format!("{error:?}"))
}

fn spawn(path: &Path, stop: &str) -> std::io::Result<child::Owned> {
    child::Owned::spawn(
        "child_migrates",
        &[(DB_ENV, path.as_os_str()), (STOP_ENV, OsStr::new(stop))],
    )
}

#[test]
#[ignore = "started by the parent tests as a child process"]
fn child_migrates() -> TestResult {
    let Some(path) = std::env::var_os(DB_ENV) else {
        return Ok(());
    };
    say(STARTED);
    db_at(Path::new(&path)).open_writer()?;
    Ok(())
}

#[test]
fn a_migration_killed_inside_a_step_leaves_the_steps_before_it() -> TestResult {
    for step in 1..=u32::try_from(STEPS.len())? {
        for point in 0..POINTS {
            let place = format!("{step}:{point}");
            let dir = TempDir::new()?;
            let path = dir.path().join("store.db");
            let stopped = spawn(&path, &place)?;
            stopped.wait_for(READY, Instant::now() + child::READY_WAIT)?;
            // Dropping the child kills and reaps it.
            drop(stopped);
            let left = version_left(&path).map_err(|error| format!("{place}: {error}"))?;
            assert_eq!(left, step - 1, "stopped at {place}");
            finish_the_list(&path).map_err(|error| format!("{place}: {error}"))?;
        }
    }
    Ok(())
}

#[test]
fn a_second_process_finishes_what_a_killed_one_left() -> TestResult {
    for step in 1..=u32::try_from(STEPS.len())? {
        let place = format!("{step}:{}", step % POINTS);
        let dir = TempDir::new()?;
        let path = dir.path().join("store.db");
        let stopped = spawn(&path, &place)?;
        stopped.wait_for(READY, Instant::now() + child::READY_WAIT)?;
        let mut second = spawn(&path, "")?;
        // Long enough for the second to reach the lock the first holds; the
        // outcome is the same if it has not.
        std::thread::sleep(Duration::from_millis(50));
        assert!(!second.exited()?, "{place}: it did not wait for the lock");
        drop(stopped);
        assert!(
            second.finish(Instant::now() + FINISH_WAIT)?,
            "{place}: the second process failed"
        );
        let left = version_left(&path).map_err(|error| format!("{place}: {error}"))?;
        assert_eq!(usize::try_from(left)?, STEPS.len(), "stopped at {place}");
        finish_the_list(&path).map_err(|error| format!("{place}: {error}"))?;
    }
    Ok(())
}

/// The next number of a small fixed sequence (splitmix64).
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut mixed = *state;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    mixed ^ (mixed >> 31)
}

#[test]
fn two_processes_killed_at_random_moments_leave_whole_steps() -> TestResult {
    // How long a child takes here, so the moments fall inside its run.
    let dir = TempDir::new()?;
    let alone = spawn(&dir.path().join("store.db"), "")?;
    alone.wait_for(STARTED, Instant::now() + child::READY_WAIT)?;
    let began = Instant::now();
    assert!(alone.finish(Instant::now() + FINISH_WAIT)?);
    let run = u64::try_from(began.elapsed().as_micros())?.max(1);

    let mut state = SEED;
    for round in 0..24 {
        let dir = TempDir::new()?;
        let path = dir.path().join("store.db");
        let moments = [next(&mut state) % run, next(&mut state) % run];
        let name = format!("seed {SEED:#x}, round {round}, killed after {moments:?} of {run} us");
        let first = spawn(&path, "")?;
        let second = spawn(&path, "")?;
        first.wait_for(STARTED, Instant::now() + child::READY_WAIT)?;
        std::thread::sleep(Duration::from_micros(moments[0]));
        drop(first);
        std::thread::sleep(Duration::from_micros(moments[1]));
        drop(second);
        version_left(&path).map_err(|error| format!("{name}: {error}"))?;
        finish_the_list(&path).map_err(|error| format!("{name}: {error}"))?;
    }
    Ok(())
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Write a file only its owner can open, as the crate requires.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

/// The main file and the log of a database whose steps, up to the one that
/// moves the log into the main file, are all in the log.
fn migrated_in_the_log() -> Result<(Vec<u8>, Vec<u8>), Boxed> {
    let dir = TempDir::new()?;
    let path = dir.path().join("store.db");
    let writer = Db::new(&path, &STEPS[..3]).open_writer()?;
    let files = (
        std::fs::read(&path)?,
        std::fs::read(sidecar(&path, "-wal"))?,
    );
    drop(writer);
    Ok(files)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 48,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_log_cut_or_torn_anywhere_holds_whole_steps(
        cut in any::<Index>(),
        torn in proptest::option::of((any::<Index>(), 1u8..)),
    ) {
        static FILES: std::sync::OnceLock<(Vec<u8>, Vec<u8>)> = std::sync::OnceLock::new();
        if FILES.get().is_none() {
            let files = migrated_in_the_log()
                .map_err(|error| TestCaseError::fail(error.to_string()))?;
            let _ = FILES.set(files);
        }
        let (main, log) = FILES.get().ok_or_else(|| TestCaseError::fail("no files"))?;
        let mut log = log.clone();
        log.truncate(cut.index(log.len() + 1));
        if let (Some((at, flip)), false) = (torn, log.is_empty()) {
            let at = at.index(log.len());
            log[at] ^= flip;
        }
        let dir = TempDir::new()?;
        let path = dir.path().join("store.db");
        write_private(&path, main)?;
        write_private(&sidecar(&path, "-wal"), &log)?;

        let fail = |error| TestCaseError::fail(format!("seed {SEED:#x}: {error}"));
        let left = version_left(&path).map_err(fail)?;
        prop_assert!(left <= 3, "seed {:#x}: version {}", SEED, left);
        finish_the_list(&path).map_err(fail)?;
        prop_assert_eq!(version_left(&path).map_err(fail)?, 4);
    }
}

/// Copy a database and its rollback journal in the middle of a write, the
/// files a crash leaves there: some pages are written, the journal can put
/// the old ones back.
fn crashed_in_rollback_mode(path: &Path, before: &str) -> TestResult {
    let dir = TempDir::new()?;
    let source = dir.path().join("source.db");
    let conn = Connection::open(&source)?;
    conn.execute_batch(before)?;
    // A cache of a few pages writes to the file before the commit.
    conn.execute_batch(
        "PRAGMA cache_size = 5;
         BEGIN IMMEDIATE;
         CREATE TABLE filler (body TEXT NOT NULL) STRICT;
         WITH RECURSIVE n (i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 200)
         INSERT INTO filler SELECT hex(zeroblob(1000)) FROM n;",
    )?;
    write_private(path, &std::fs::read(&source)?)?;
    write_private(
        &sidecar(path, "-journal"),
        &std::fs::read(sidecar(&source, "-journal"))?,
    )?;
    conn.execute_batch("ROLLBACK;")?;
    Ok(())
}

#[test]
fn a_write_recovers_a_store_a_crash_left_in_rollback_mode() -> TestResult {
    const OLDER: &str = "CREATE TABLE older (id INTEGER NOT NULL) STRICT;
         INSERT INTO older VALUES (1), (2);";
    for (before, kept) in [("", 0), (OLDER, 2)] {
        let dir = TempDir::new()?;
        let path = dir.path().join("store.db");
        crashed_in_rollback_mode(&path, before)?;
        let db = db_at(&path);
        for (name, result) in [
            ("read", db.read()),
            ("strict", db.read_strict()),
            ("snapshot", db.read_snapshot()),
        ] {
            assert!(result.is_err(), "{name} read an unfinished write");
        }
        assert!(
            sidecar(&path, "-journal").exists(),
            "a reader changed the files"
        );

        finish_the_list(&path).map_err(|error| format!("after {before:?}: {error}"))?;
        let reader = db.read()?;
        let count = |sql: &str| reader.query_row(sql, [], |row| row.get::<_, i64>(0));
        assert_eq!(
            count("SELECT count(*) FROM sqlite_schema WHERE name = 'filler'")?,
            0,
            "the unfinished write was kept"
        );
        if kept > 0 {
            assert_eq!(count("SELECT count(*) FROM older")?, kept);
        }
    }
    Ok(())
}

#[test]
fn a_newer_store_a_crash_left_in_rollback_mode_is_refused_with_its_rows_whole() -> TestResult {
    let dir = TempDir::new()?;
    let path = dir.path().join("store.db");
    crashed_in_rollback_mode(
        &path,
        "CREATE TABLE future (id INTEGER NOT NULL) STRICT;
         INSERT INTO future VALUES (1), (2), (3);
         PRAGMA user_version = 99;",
    )?;
    let result = db_at(&path).open_writer();
    assert!(
        matches!(result, Err(Error::Incompatible { found: 99, .. })),
        "{result:?}"
    );
    let conn = Connection::open(&path)?;
    let look = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0));
    assert_eq!(look("SELECT count(*) FROM future")?, 3);
    assert_eq!(look("SELECT count(*) FROM sqlite_schema")?, 1);
    assert_eq!(look("PRAGMA user_version")?, 99);
    let mode: String = conn.query_row("PRAGMA journal_mode", [], |row| row.get(0))?;
    assert_eq!(mode, "delete", "the refused store was switched to WAL");
    Ok(())
}
