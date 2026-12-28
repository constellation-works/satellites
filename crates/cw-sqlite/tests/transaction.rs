//! The write transaction through the public API, on temporary roots:
//! commit, rollback, a second writer waiting out the lock, by the clock, and
//! a read during a write.
//!
//! The lock tests measure wall-clock time, so it has an explicit deadline
//! and `.config/nextest.toml` runs this file's tests alone.

#![expect(
    clippy::disallowed_methods,
    reason = "transaction fixture: reads the variable that names the database a held-write child \
        uses, the one fact the child needs"
)]

mod child;

use cw_base::Kind;
use cw_sqlite::{Db, Error, Step};
use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

const MIGRATIONS: &[Step] = &[Step::sql("CREATE TABLE t (v INTEGER NOT NULL) STRICT;")];

/// Set on a child this file starts: the database it writes to.
const HOLD_ENV: &str = "CW_SQLITE_TEST_HOLD_WRITE";

/// What the child prints once its write transaction holds the lock, with a
/// row inserted and not committed.
const READY: &str = "cw-sqlite-test-child-holds-a-write";

/// How long a write or checkpoint waits for a lock that will not be released.
const SHORT_WAIT: Duration = Duration::from_millis(300);

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Boxed = Box<dyn std::error::Error>;

fn values(db: &Db) -> Result<Vec<i64>, Boxed> {
    let reader = db.read()?;
    let mut statement = reader.prepare("SELECT v FROM t ORDER BY v")?;
    let rows = statement
        .query_map([], |row| row.get(0))?
        .collect::<Result<Vec<i64>, _>>()?;
    Ok(rows)
}

fn insert(db: &Db, value: i64) -> Result<(), Boxed> {
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (?1)", [value])?;
        Ok(())
    })
}

#[test]
fn write_commits_on_ok() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    assert_eq!(values(&db)?, vec![1]);
    Ok(())
}

#[test]
fn write_rolls_back_on_err() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    insert(&db, 1)?;
    let result: Result<(), Boxed> = db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (2)", [])?;
        Err("the caller changed its mind".into())
    });
    assert!(result.is_err());
    assert_eq!(values(&db)?, vec![1]);
    Ok(())
}

#[test]
fn a_write_that_ends_its_own_transaction_is_named_and_what_it_committed_stays() -> TestResult {
    for (end, kept) in [
        ("COMMIT", vec![1]),
        ("ROLLBACK", vec![]),
        // Past the end, each statement commits by itself.
        ("ROLLBACK; INSERT INTO t VALUES (2)", vec![2]),
    ] {
        let root = tempfile::tempdir()?;
        let db = Db::new(root.path().join("store.db"), MIGRATIONS);
        let ended = db.write(|tx| {
            tx.execute_batch(&format!("INSERT INTO t VALUES (1); {end};"))
                .map_err(|error| Error::sqlite("insert into", db.path(), error))
        });
        let Err(error @ Error::TransactionEnded { step: None, .. }) = ended else {
            return Err(format!("{end}: {ended:?}").into());
        };
        assert_eq!(error.kind(), Kind::Internal, "{end}");
        assert_eq!(
            error.to_string(),
            format!(
                "a write on {} returned successfully after its transaction ended",
                db.path().display()
            ),
            "{end}"
        );
        assert_eq!(values(&db)?, kept, "{end}");
    }
    Ok(())
}

#[test]
fn a_commit_inside_a_write_stays_when_the_callback_then_fails() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    let result: Result<(), Boxed> = db.write(|tx| {
        tx.execute_batch("INSERT INTO t VALUES (1); COMMIT;")?;
        Err("failed after the commit".into())
    });
    let err = result.err().ok_or("the callback's error was lost")?;
    assert_eq!(err.to_string(), "failed after the commit");
    assert_eq!(values(&db)?, vec![1]);
    Ok(())
}

#[test]
fn a_handled_statement_error_that_implicitly_ends_the_transaction_is_rejected() -> TestResult {
    const ROLLBACK_MIGRATIONS: &[Step] = &[Step::sql(
        "CREATE TABLE t (v INTEGER NOT NULL UNIQUE) STRICT;",
    )];

    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), ROLLBACK_MIGRATIONS);
    let ended = db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (1)", [])
            .map_err(|error| Error::sqlite("insert into", db.path(), error))?;
        let statement = tx.execute("INSERT OR ROLLBACK INTO t VALUES (1)", []);
        assert!(statement.is_err(), "the duplicate insert must fail");
        Ok::<_, Error>(())
    });
    let Err(error @ Error::TransactionEnded { step: None, .. }) = ended else {
        return Err(format!("implicit rollback: {ended:?}").into());
    };

    assert_eq!(error.kind(), Kind::Internal);
    assert_eq!(
        error.to_string(),
        format!(
            "a write on {} returned successfully after its transaction ended",
            db.path().display()
        )
    );
    assert_eq!(values(&db)?, vec![]);
    Ok(())
}

/// Not a test: the body of the child process [`hold_in_child`] starts. It
/// inserts a row in a write transaction, says so on stdout, and holds the
/// transaction open until stdin closes; then it rolls back.
#[test]
#[ignore = "run only as the child of hold_in_child"]
fn child_holds_a_write_until_stdin_closes() -> TestResult {
    let Some(path) = std::env::var_os(HOLD_ENV) else {
        return Ok(());
    };
    let db = Db::new(Path::new(&path), MIGRATIONS).lock_wait(Duration::from_secs(10));
    let held: Result<(), Boxed> = db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (99)", [])?;
        let mut out = std::io::stdout().lock();
        writeln!(out, "{READY}")?;
        out.flush()?;
        child::until_stdin_closes()?;
        Err("released without committing".into())
    });
    assert!(held.is_err());
    Ok(())
}

/// A child process holding a write transaction on the database at `path`;
/// it rolls back and exits when it is finished, and is killed if dropped.
fn hold_in_child(path: &Path) -> Result<child::Owned, Boxed> {
    let held = child::Owned::spawn(
        "child_holds_a_write_until_stdin_closes",
        &[(HOLD_ENV, path.as_os_str())],
    )?;
    held.wait_for(READY, Instant::now() + child::READY_WAIT)?;
    Ok(held)
}

fn release(held: child::Owned) -> TestResult {
    let exited = held.finish(Instant::now() + child::READY_WAIT)?;
    assert!(exited, "the child failed or did not exit");
    Ok(())
}

#[test]
fn a_blocked_write_gives_up_within_twice_its_lock_wait_by_the_clock() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    insert(&Db::new(&path, MIGRATIONS), 1)?;
    let child = hold_in_child(&path)?;
    let started = Instant::now();
    let result = Db::new(&path, MIGRATIONS)
        .lock_wait(SHORT_WAIT)
        .write(|_| Ok::<_, Error>(()));
    let waited = started.elapsed();
    release(child)?;
    assert_lock_deadline(result, waited)
}

// The wall-clock tests exercise the public <2x contract with enough margin
// for scheduler stalls. The shared retry decision also has an exact 80 ms
// cutoff test with simulated wake times (ORB-37184).
#[track_caller]
fn assert_lock_deadline(result: Result<(), Error>, waited: Duration) -> TestResult {
    let err = result.err().ok_or("the blocked operation succeeded")?;
    assert!(matches!(err, Error::Locked { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::Busy);
    assert!(waited >= SHORT_WAIT, "gave up after {waited:?}");
    assert!(
        waited < SHORT_WAIT * 2,
        "waited {waited:?} for a {SHORT_WAIT:?} lock wait"
    );
    Ok(())
}

#[test]
fn a_read_during_a_write_sees_the_last_committed_state() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    let db = Db::new(&path, MIGRATIONS);
    insert(&db, 1)?;
    let child = hold_in_child(&path)?;
    let during = values(&db);
    release(child)?;
    assert_eq!(during?, vec![1]);
    assert_eq!(values(&db)?, vec![1]);
    Ok(())
}

#[test]
fn a_blocked_checkpoint_gives_up_within_twice_its_lock_wait_by_the_clock() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    let db = Db::new(&path, MIGRATIONS);
    insert(&db, 1)?;
    let reader = db.read()?;
    let started = Instant::now();
    let result = Db::new(&path, MIGRATIONS)
        .lock_wait(SHORT_WAIT)
        .checkpoint_truncate();
    let waited = started.elapsed();
    drop(reader);
    assert_lock_deadline(result, waited)
}
