//! Damaged files through the public API: arbitrary bytes in place of a
//! database, and a real one with bytes changed, cut off or added. Every call
//! answers with a value or a typed error, and one that reads or refuses
//! leaves the database and its log as they were.
//!
//! Every run draws the same cases from a fixed seed. To search further,
//! change the seed or the case counts and run again. A failure prints the
//! seed and the smallest failing case.

#![expect(
    clippy::disallowed_methods,
    reason = "damage fixture: writes raw, damaged database files and reads back what a call left"
)]

use cw_sqlite::rusqlite::{self, Connection, ErrorCode};
use cw_sqlite::{Db, Error, Step};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::{Just, ProptestConfig, Strategy, any, prop_oneof};
use proptest::sample::{Index, select};
use proptest::test_runner::{RngSeed, TestCaseError};
use proptest::{prop_assert, proptest};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const SEED: u64 = 0x39109;

const STEPS: &[Step] = &[
    Step::sql("CREATE TABLE item (id INTEGER PRIMARY KEY, body TEXT NOT NULL) STRICT;"),
    Step::sql(
        "CREATE INDEX item_body ON item (body);
         CREATE TABLE seen (id INTEGER NOT NULL) STRICT;
         CREATE TRIGGER item_seen AFTER INSERT ON item
         BEGIN INSERT INTO seen VALUES (new.id); END;",
    ),
];

/// The files beside each other that make one database, by suffix.
const SUFFIXES: [&str; 4] = ["", "-wal", "-shm", "-journal"];

/// How long a call may take, on a busy machine and with [`db_at`]'s lock
/// wait: nothing here holds a lock, so no call has anything to wait for.
const ANSWER_WITHIN: Duration = Duration::from_secs(5);

/// How long SQLite's own retry of a log its index does not match may take:
/// about 10 seconds, outside the lock wait.
const PROTOCOL_WITHIN: Duration = Duration::from_secs(30);

const CALLS: [Call; 8] = [
    Call::Read,
    Call::Strict,
    Call::Snapshot,
    Call::Check,
    Call::Preflight,
    Call::Write,
    Call::OpenWriter,
    Call::Checkpoint,
];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The bytes of a database's files, in the order of [`SUFFIXES`].
type Files = [Option<Vec<u8>>; 4];

/// One change to one file.
#[derive(Debug, Clone)]
enum Edit {
    /// Write `bytes` over what is at `at`.
    Set { at: usize, bytes: Vec<u8> },
    /// Write `bytes` somewhere in the file.
    SetAnywhere { at: Index, bytes: Vec<u8> },
    /// Keep only the bytes before this place.
    Cut(Index),
    /// Add `bytes` at the end.
    Grow(Vec<u8>),
}

/// What a case starts from.
#[derive(Debug, Clone)]
enum Start {
    /// These bytes in place of a database.
    Bytes(Vec<u8>),
    /// A database whose rows are all in the main file.
    Checkpointed,
    /// A database whose last rows are only in the `-wal`.
    Logged,
}

/// Every public call that opens the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Read,
    Strict,
    Snapshot,
    Check,
    Preflight,
    Write,
    OpenWriter,
    Checkpoint,
}

impl Call {
    /// Whether the call never writes a row.
    fn reads(self) -> bool {
        !matches!(self, Self::Write | Self::OpenWriter | Self::Checkpoint)
    }

    /// Whether the call promises to create no file either.
    fn creates_nothing(self) -> bool {
        matches!(self, Self::Strict | Self::Snapshot | Self::Preflight)
    }

    fn run(self, db: &Db) -> Result<(), Error> {
        match self {
            Self::Read => db.read().map(|reader| scan_quietly(&reader)),
            Self::Strict => db.read_strict().map(|reader| scan_quietly(&reader)),
            Self::Snapshot => db.read_snapshot().map(|reader| scan_quietly(&reader)),
            Self::Check => db.check(),
            Self::Preflight => db.preflight(),
            Self::Write => db.write(|tx| insert(tx, db.path())),
            Self::OpenWriter => {
                let writer = db.open_writer()?;
                scan_quietly(&writer);
                insert(&writer, db.path())
            }
            Self::Checkpoint => db.checkpoint_truncate(),
        }
    }
}

fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn db_at(path: &Path) -> Db {
    Db::new(path, STEPS).lock_wait(Duration::from_millis(200))
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn insert(conn: &Connection, path: &Path) -> Result<(), Error> {
    conn.execute("INSERT INTO item (body) VALUES ('added')", [])
        .map(drop)
        .map_err(|error| Error::sqlite("insert an item into", path, error))
}

/// Read every row of every table.
fn scan(conn: &Connection) -> rusqlite::Result<()> {
    read_all(conn, "SELECT id, body FROM item NOT INDEXED")?;
    read_all(conn, "SELECT rowid, id FROM seen")
}

fn read_all(conn: &Connection, sql: &str) -> rusqlite::Result<()> {
    let mut statement = conn.prepare(sql)?;
    let mut rows = statement.query([])?;
    while let Some(row) = rows.next()? {
        row.get_ref(0)?;
        row.get_ref(1)?;
    }
    Ok(())
}

/// [`scan`] and a read through the index, where damage the open did not meet
/// may show as an error.
fn scan_quietly(conn: &Connection) {
    let _ = scan(conn);
    let _ = read_all(conn, "SELECT rowid, body FROM item ORDER BY body");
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

fn files_at(path: &Path) -> std::io::Result<Files> {
    let mut files = Files::default();
    for (file, suffix) in files.iter_mut().zip(SUFFIXES) {
        *file = match std::fs::read(sidecar(path, suffix)) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
    }
    Ok(files)
}

fn write_files(path: &Path, files: &Files) -> std::io::Result<()> {
    for (file, suffix) in files.iter().zip(SUFFIXES) {
        if let Some(bytes) = file {
            write_private(&sidecar(path, suffix), bytes)?;
        }
    }
    Ok(())
}

/// The files of a healthy database, copied while its writer is open, so the
/// `-wal` still holds what no checkpoint moved.
fn healthy(logged: bool) -> Result<Files, Box<dyn std::error::Error>> {
    let dir = TempDir::new()?;
    let path = dir.path().join("store.db");
    let writer = db_at(&path).open_writer()?;
    for id in 0..60 {
        if logged && id == 40 {
            writer.checkpoint_truncate()?;
        }
        let body = format!("item {id} {}", "text ".repeat(30));
        writer.execute("INSERT INTO item (body) VALUES (?1)", [body])?;
    }
    if !logged {
        writer.checkpoint_truncate()?;
    }
    let files = files_at(&path)?;
    drop(writer);
    Ok(files)
}

/// The healthy files, built once.
fn start_files(start: &Start) -> std::io::Result<Files> {
    static CHECKPOINTED: OnceLock<Files> = OnceLock::new();
    static LOGGED: OnceLock<Files> = OnceLock::new();
    let (cell, logged) = match start {
        Start::Bytes(bytes) => return Ok([Some(bytes.clone()), None, None, None]),
        Start::Checkpointed => (&CHECKPOINTED, false),
        Start::Logged => (&LOGGED, true),
    };
    if let Some(files) = cell.get() {
        return Ok(files.clone());
    }
    let files = healthy(logged).map_err(|error| std::io::Error::other(error.to_string()))?;
    Ok(cell.get_or_init(|| files).clone())
}

fn apply(bytes: &mut Vec<u8>, edit: &Edit) {
    let (at, new) = match edit {
        Edit::Cut(at) => {
            bytes.truncate(at.index(bytes.len() + 1));
            return;
        }
        Edit::Grow(new) => {
            bytes.extend_from_slice(new);
            return;
        }
        Edit::Set { at, bytes: new } => (*at, new),
        Edit::SetAnywhere { at, bytes: new } => (at.index(bytes.len().max(1)), new),
    };
    for (place, byte) in bytes.iter_mut().skip(at).zip(new) {
        *place = *byte;
    }
}

fn edits() -> impl Strategy<Value = Vec<(usize, Edit)>> {
    let edit = prop_oneof![
        // The database header, and the log's and its first frame's.
        4 => (0usize..108, vec(any::<u8>(), 1..5)).prop_map(|(at, bytes)| Edit::Set { at, bytes }),
        6 => (any::<Index>(), vec(any::<u8>(), 1..9))
            .prop_map(|(at, bytes)| Edit::SetAnywhere { at, bytes }),
        2 => any::<Index>().prop_map(Edit::Cut),
        1 => vec(any::<u8>(), 1..600).prop_map(Edit::Grow),
    ];
    // The main file most often, then the log, then the index.
    vec((select(vec![0usize, 0, 0, 1, 1, 2]), edit), 1..5)
}

/// The start of the log: its header and the first frame's.
fn head(files: &Files) -> Option<&[u8]> {
    files[1].as_deref().map(|log| &log[..log.len().min(56)])
}

/// Whether the main file is all there is, at the last version and in WAL mode
/// by its header.
fn settled(files: &Files) -> bool {
    let version = u32::try_from(STEPS.len()).unwrap_or(u32::MAX).to_be_bytes();
    let main = files[0].as_deref().unwrap_or_default();
    main.get(18..20) == Some(&[2, 2])
        && main.get(60..64) == Some(&version[..])
        && files[1].as_ref().is_none_or(Vec::is_empty)
        && files[3].is_none()
}

/// Run every call on its own copy of `files` and check what it left.
fn check_every_call(files: &Files) -> Result<(), TestCaseError> {
    for call in CALLS {
        let dir = TempDir::new()?;
        let path = dir.path().join("store.db");
        write_files(&path, files)?;
        let db = db_at(&path);
        let began = Instant::now();
        let result = call.run(&db);
        let took = began.elapsed();
        prop_assert!(
            took < ANSWER_WITHIN,
            "seed {SEED:#x}: {call:?} took {took:?}, answering {result:?}"
        );
        let after = files_at(&path)?;

        let refused_unread = matches!(
            result,
            Err(Error::File(_) | Error::Missing { .. } | Error::Incompatible { .. })
        );
        // Nothing to migrate, to move out of the log or to switch to WAL: a
        // write that fails has nothing to leave behind.
        let refused_settled = result.is_err() && settled(files);
        for (place, suffix) in SUFFIXES.iter().enumerate() {
            let kept = match *suffix {
                "" => call.reads() || refused_unread || refused_settled,
                // An ordinary read may create a missing log; it never edits one.
                "-wal" => (call.reads() || refused_unread) && files[place].is_some(),
                _ => false,
            };
            if kept || call.creates_nothing() {
                prop_assert!(
                    files[place] == after[place],
                    "seed {SEED:#x}: {call:?} changed the {suffix:?} file from {:?} to {:?} bytes, answering {result:?}",
                    files[place].as_ref().map(Vec::len),
                    after[place].as_ref().map(Vec::len),
                );
            }
        }
        // The check is SQLite's quick one: it vouches for the tables' rows, and
        // does not compare an index with its table.
        if call == Call::Check && result.is_ok() {
            let reader = db
                .read()
                .map_err(|error| TestCaseError::fail(error.to_string()))?;
            let corrupt = scan(&reader)
                .is_err_and(|error| error.sqlite_error_code() == Some(ErrorCode::DatabaseCorrupt));
            prop_assert!(
                !corrupt,
                "seed {SEED:#x}: check passed a database whose rows cannot be read"
            );
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(config(48))]

    #[test]
    fn arbitrary_bytes_are_answered_with_a_typed_error_and_left_alone(
        bytes in prop_oneof![
            vec(any::<u8>(), 0..200),
            vec(any::<u8>(), 200..9000),
            // SQLite's own magic, then anything.
            vec(any::<u8>(), 84..9000).prop_map(|rest| {
                let mut bytes = b"SQLite format 3\0".to_vec();
                bytes.extend(rest);
                bytes
            }),
        ],
        log in option::of(vec(any::<u8>(), 0..5000)),
        journal in option::weighted(0.2, vec(any::<u8>(), 0..2000)),
    ) {
        let mut files = start_files(&Start::Bytes(bytes))?;
        files[1] = log;
        files[3] = journal;
        check_every_call(&files)?;
    }

    #[test]
    fn a_damaged_database_is_answered_and_a_refused_or_read_one_is_left_alone(
        start in prop_oneof![Just(Start::Checkpointed), Just(Start::Logged)],
        edits in edits(),
        lost in option::weighted(0.2, 1usize..3),
    ) {
        let mut files = start_files(&start)?;
        for (file, edit) in &edits {
            if let Some(bytes) = files[*file].as_mut() {
                apply(bytes, edit);
            }
        }
        if let Some(lost) = lost {
            files[lost] = None;
        }
        // A strict read of a log whose start does not match its index takes
        // SQLite's 10 seconds: one test has that case, the others go without
        // the index.
        if head(&files) != head(&start_files(&start)?) {
            files[2] = None;
        }
        check_every_call(&files)?;
    }
}

#[test]
fn an_undamaged_copy_passes_every_call() -> TestResult {
    for start in [Start::Checkpointed, Start::Logged] {
        let files = start_files(&start)?;
        for call in CALLS {
            let dir = TempDir::new()?;
            let path = dir.path().join("store.db");
            write_files(&path, &files)?;
            let result = call.run(&db_at(&path));
            // A copied index belongs to no open connection, so a strict read
            // of it is refused, as documented.
            let refused = matches!(call, Call::Strict | Call::Snapshot)
                && matches!(result, Err(Error::WalUnavailable { .. }));
            assert!(result.is_ok() || refused, "{start:?} {call:?}: {result:?}");
        }
    }
    Ok(())
}

#[test]
fn a_log_beside_a_database_that_lost_its_pages_is_kept_and_the_store_is_corrupt() -> TestResult {
    let mut files = start_files(&Start::Logged)?;
    for lost in [vec![], vec![0]] {
        files[0] = Some(lost);
        for call in CALLS {
            let dir = TempDir::new()?;
            let path = dir.path().join("store.db");
            write_files(&path, &files)?;
            let result = call.run(&db_at(&path));
            assert!(
                matches!(result, Err(Error::Corrupt { .. })),
                "{call:?}: {result:?}"
            );
            assert!(files == files_at(&path)?, "{call:?} changed a file");
        }
    }
    Ok(())
}

#[test]
fn a_write_starts_over_where_only_the_database_file_was_deleted() -> TestResult {
    let mut files = start_files(&Start::Logged)?;
    files[0] = None;
    for call in CALLS {
        let dir = TempDir::new()?;
        let path = dir.path().join("store.db");
        write_files(&path, &files)?;
        let db = db_at(&path);
        let result = call.run(&db);
        if matches!(call, Call::Write | Call::OpenWriter) {
            result?;
            db.check()?;
            let items: i64 = db
                .read()?
                .query_row("SELECT count(*) FROM item", [], |row| row.get(0))?;
            assert_eq!(items, 1, "{call:?} kept rows of the old log");
            continue;
        }
        let missing = matches!(result, Err(Error::Missing { .. }));
        let nothing_newer = call == Call::Preflight && result.is_ok();
        assert!(missing || nothing_newer, "{call:?}: {result:?}");
        assert!(files == files_at(&path)?, "{call:?} changed a file");
    }
    Ok(())
}

#[test]
fn an_empty_file_with_no_log_is_a_store_nothing_was_written_to() -> TestResult {
    let dir = TempDir::new()?;
    let path = dir.path().join("store.db");
    write_private(&path, b"")?;
    let db = db_at(&path);
    assert!(matches!(db.read(), Err(Error::Missing { .. })));
    db.write(|tx| insert(tx, &path))?;
    let items: i64 = db
        .read()?
        .query_row("SELECT count(*) FROM item", [], |row| row.get(0))?;
    assert_eq!(items, 1);
    Ok(())
}

#[test]
fn a_strict_read_of_a_log_its_index_does_not_match_is_refused_until_a_write() -> TestResult {
    let mut files = start_files(&Start::Logged)?;
    // A log a crash left with a header and no frame yet.
    if let Some(log) = files[1].as_mut() {
        log.truncate(32);
    }
    // Both take SQLite's 10 seconds, so side by side.
    std::thread::scope(|scope| {
        let calls = [Call::Strict, Call::Snapshot].map(|call| {
            let files = &files;
            scope.spawn(move || -> Result<(), String> {
                let text = |error: std::io::Error| error.to_string();
                let dir = TempDir::new().map_err(text)?;
                let path = dir.path().join("store.db");
                write_files(&path, files).map_err(text)?;
                let db = db_at(&path);
                let began = Instant::now();
                let result = call.run(&db);
                let took = began.elapsed();
                let refused = matches!(result, Err(Error::WalUnavailable { .. }));
                if !refused || took > PROTOCOL_WITHIN {
                    return Err(format!("{call:?} took {took:?}, answering {result:?}"));
                }
                if *files != files_at(&path).map_err(text)? {
                    return Err(format!("{call:?} changed a file"));
                }
                Call::Write.run(&db).map_err(|error| format!("{error:?}"))?;
                call.run(&db)
                    .map_err(|error| format!("after a write: {error:?}"))
            })
        });
        for call in calls {
            call.join().map_err(|_| "a call panicked")??;
        }
        Ok(())
    })
}
