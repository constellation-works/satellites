//! Error classes through the public API, on temporary roots.

use cw_base::Kind;
use cw_sqlite::{Db, Error, Step};

const MIGRATIONS: &[Step] = &[Step::sql("CREATE TABLE t (v INTEGER NOT NULL) STRICT;")];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Every case by name, with no wildcard: this stops compiling when the enum gains a case or becomes
/// `#[non_exhaustive]`, as a program's own code table is meant to.
const fn code(error: &Error) -> &'static str {
    match error {
        Error::Missing { .. } => "missing",
        Error::WalUnavailable { .. } => "wal_unavailable",
        Error::Locked { .. } => "locked",
        Error::Corrupt { .. } => "corrupt",
        Error::CheckFailed { .. } => "check_failed",
        Error::Incompatible { .. } => "incompatible",
        Error::Unsettled { .. } => "unsettled",
        Error::NotWal { .. } => "not_wal",
        Error::RollbackJournal { .. } => "rollback_journal",
        Error::ReadOnly { .. } => "read_only",
        Error::TransactionEnded { .. } => "transaction_ended",
        Error::Migration { .. } => "migration",
        Error::Sqlite { .. } => "sqlite",
        Error::File(_) => "file",
    }
}

#[test]
fn a_program_can_give_every_case_a_code_without_a_wildcard() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    assert_eq!(db.read().err().as_ref().map(code), Some("missing"));
    Ok(())
}

#[test]
fn a_file_that_is_not_a_database_is_corrupt() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    cw_fs::write_atomic(db.path(), &[b'x'; 4096])?;
    let err = db
        .write(|_| Ok::<_, Error>(()))
        .err()
        .ok_or("garbage was opened")?;
    assert!(matches!(err, Error::Corrupt { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::Corrupt);
    assert_eq!(
        db.read().err().map(|error| error.kind()),
        Some(Kind::Corrupt)
    );
    Ok(())
}

#[test]
fn check_passes_on_a_healthy_database() -> TestResult {
    let root = tempfile::tempdir()?;
    let db = Db::new(root.path().join("store.db"), MIGRATIONS);
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (1)", [])?;
        Ok::<_, Box<dyn std::error::Error>>(())
    })?;
    db.check()?;
    Ok(())
}
