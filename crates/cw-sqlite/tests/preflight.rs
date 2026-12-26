//! The schema preflight through the public API, on temporary roots: what
//! [`Db::preflight`] answers for each state of a database and its
//! write-ahead log, and that it creates and changes no file, also with the
//! directory and every file read-only.
//!
//! The build under test has two steps, so version 2 is *compatible* and
//! version 3 is *newer*. Every case goes through [`check`], which takes a
//! snapshot of the directory (names, and every file's bytes, size and
//! modification time, the `-shm` included), calls the preflight, compares,
//! makes the directory and every file read-only, calls it again, and
//! compares again.
//!
//! The state "commit frame written, not yet visible" is built without
//! touching SQLite's internals: a connection holds the database open, so its
//! `-shm` stays live; the test copies the main file and the `-wal` to a twin,
//! commits the version change on the twin, and appends the bytes the twin's
//! log gained to the original's log. The frames chain from the same
//! checksums, so they are valid in the original, and the original's `-shm`
//! was never told. Each such case first asserts with a real SQLite reader
//! that readers still see the old version.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "preflight fixture: copies, edits, removes and chmods raw database and sidecar files, \
        and reads the child's environment, to build each state the call answers for"
)]
#![expect(
    clippy::disallowed_types,
    reason = "preflight fixture: opens a raw -wal and main file directly, to append, cut and edit \
        the frames each case needs"
)]

mod child;

use cw_base::Kind;
use cw_sqlite::rusqlite::config::DbConfig;
use cw_sqlite::rusqlite::{Connection, OpenFlags};
use cw_sqlite::{Db, Error, Step};
use std::io::{Seek as _, SeekFrom, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const STEP_1: Step = Step::sql("CREATE TABLE t (v INTEGER NOT NULL) STRICT;");

const STEP_2: Step = Step::sql("CREATE TABLE u (v INTEGER NOT NULL) STRICT;");

const STEP_3: Step = Step::sql("CREATE TABLE w (v INTEGER NOT NULL) STRICT;");

/// An older build: version 1.
const OLDER: &[Step] = &[STEP_1];

/// The build under test: version 2 is its last step.
const THIS: &[Step] = &[STEP_1, STEP_2];

/// A newer build: version 3.
const NEWER: &[Step] = &[STEP_1, STEP_2, STEP_3];

const SUPPORTED: u32 = 2;

/// The size of a page of the databases the crate makes.
const PAGE: usize = 4096;

// --- The log, as the tests read and write it themselves --------------------

const WAL_HEADER: usize = 32;

const FRAME_HEADER: usize = 24;

/// Set on a child this file starts: the database it opens.
const DB_ENV: &str = "CW_SQLITE_PREFLIGHT_DB";

/// Set on a child this file starts: `1` to open with power-safe overwrite.
const PSOW_ENV: &str = "CW_SQLITE_PREFLIGHT_PSOW";

/// What a child prints once it holds the database.
const READY: &str = "cw-sqlite-preflight-child-ready";

/// How many times the cycling child opens, commits and closes.
const CYCLES: u32 = 100;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Boxed = Box<dyn std::error::Error>;

/// What a preflight answered, in the terms the tests compare.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Ok,
    Incompatible(u32),
    Unsettled { low: u32, high: u32 },
    Corrupt,
    RollbackJournal,
    WalUnavailable,
    File,
    Locked,
    Other(String),
}

/// One entry of a directory: its name, size, bytes and modification time.
type Entry = (String, u64, Vec<u8>, SystemTime);

/// The write bits of `dir` and every file in it taken away until dropped;
/// every other bit is kept, so a mode the call refuses stays refused.
struct ReadOnly {
    restore: Vec<(PathBuf, u32)>,
}

impl ReadOnly {
    fn new(dir: &Path) -> std::io::Result<Self> {
        let mut restore = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            restore.push((path.clone(), mode(&path)?));
        }
        restore.push((dir.to_path_buf(), mode(dir)?));
        for (path, mode) in &restore {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & !0o222))?;
        }
        Ok(Self { restore })
    }
}

impl Drop for ReadOnly {
    fn drop(&mut self) {
        // The directory first, so its files can be restored.
        for (path, mode) in self.restore.iter().rev() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(*mode));
        }
    }
}

/// A database at version 1 whose committed rows are in its log, held open by
/// `holder` (a plain connection, `psow` as given), so its `-shm` is live and
/// its log ends where the `-shm` says it does.
struct Store {
    root: tempfile::TempDir,
    path: PathBuf,
    holder: Option<Connection>,
}

impl Store {
    /// The store with no holder yet: version 1, an empty `-wal`.
    fn empty() -> Result<Self, Boxed> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("store.db");
        Db::new(&path, OLDER).write(|_| Ok::<_, Error>(()))?;
        Db::new(&path, OLDER).checkpoint_truncate()?;
        Ok(Self {
            root,
            path,
            holder: None,
        })
    }

    /// The store, held by a plain connection that has committed a row.
    fn held(psow: bool) -> Result<Self, Boxed> {
        let mut store = Self::empty()?;
        let holder = plain(&store.path, psow)?;
        holder.execute("INSERT INTO t VALUES (1)", [])?;
        store.holder = Some(holder);
        Ok(store)
    }

    fn db(&self) -> Db {
        this(&self.path)
    }

    fn holder(&self) -> Result<&Connection, Boxed> {
        Ok(self.holder.as_ref().ok_or("no holder")?)
    }

    fn wal(&self) -> PathBuf {
        sidecar(&self.path, "-wal")
    }
}

/// One frame of the log: its offset, page number and commit size.
#[derive(Debug, Clone, Copy)]
struct FrameAt {
    at: usize,
    page: u32,
    commit: u32,
}

fn outcome(result: Result<(), Error>) -> Outcome {
    match result {
        Ok(()) => Outcome::Ok,
        Err(Error::Incompatible {
            found, supported, ..
        }) => {
            assert_eq!(supported, SUPPORTED);
            Outcome::Incompatible(found)
        }
        Err(Error::Unsettled {
            low,
            high,
            supported,
            ..
        }) => {
            assert_eq!(supported, SUPPORTED);
            Outcome::Unsettled { low, high }
        }
        Err(Error::Corrupt { .. }) => Outcome::Corrupt,
        Err(Error::RollbackJournal { .. }) => Outcome::RollbackJournal,
        Err(Error::WalUnavailable { .. }) => Outcome::WalUnavailable,
        Err(Error::File(_)) => Outcome::File,
        Err(Error::Locked { .. }) => Outcome::Locked,
        Err(error) => Outcome::Other(format!("{error:?}")),
    }
}

/// The build under test on `path`.
fn this(path: &Path) -> Db {
    Db::new(path, THIS)
}

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Every entry in `dir`, sorted by name.
fn snapshot(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut entries = std::fs::read_dir(dir)?
        .map(|entry| {
            let entry = entry?;
            let meta = entry.metadata()?;
            Ok((
                entry.file_name().to_string_lossy().into_owned(),
                meta.len(),
                std::fs::read(entry.path())?,
                meta.modified()?,
            ))
        })
        .collect::<std::io::Result<Vec<_>>>()?;
    entries.sort();
    Ok(entries)
}

/// Every name in `dir`, sorted.
fn names(dir: &Path) -> std::io::Result<Vec<String>> {
    Ok(snapshot(dir)?.into_iter().map(|entry| entry.0).collect())
}

fn mode(path: &Path) -> std::io::Result<u32> {
    Ok(std::fs::symlink_metadata(path)?.permissions().mode() & 0o7777)
}

/// Call the preflight on `db`, writable and then read-only, and check that
/// both give `expected` and that nothing in its directory changed.
fn check(db: &Db, expected: &Outcome) -> TestResult {
    let dir = db.path().parent().ok_or("no directory")?;
    let before = snapshot(dir)?;
    assert_eq!(&outcome(db.preflight()), expected, "writable");
    assert_eq!(snapshot(dir)?, before, "the call changed a file");

    let read_only = ReadOnly::new(dir)?;
    let got = outcome(db.preflight());
    let after = snapshot(dir);
    drop(read_only);
    assert_eq!(&got, expected, "read-only");
    assert_eq!(after?, before, "the read-only call changed a file");
    Ok(())
}

/// A plain connection, as another tool or a newer build has one: WAL,
/// `synchronous = FULL` (so a commit is synced and, without power-safe
/// overwrite, padded), no automatic checkpoint and none on close, so its
/// commits stay in the log. `psow` false opens it with `psow=0`.
fn plain(path: &Path, psow: bool) -> Result<Connection, Boxed> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = if psow {
        Connection::open_with_flags(path, flags)?
    } else {
        Connection::open_with_flags(format!("file:{}?psow=0", path.display()), flags)?
    };
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    assert_eq!(mode, "wal");
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA wal_autocheckpoint = 0;")?;
    Ok(conn)
}

/// The version a real SQLite reader of `path` sees now, through a build that
/// knows every version here.
fn readers_see(path: &Path) -> Result<u32, Boxed> {
    Ok(Db::new(path, NEWER).read()?.version())
}

/// Commit `PRAGMA user_version = version` on a twin of the database at
/// `path` and append the frames the twin's log gained to the original's log,
/// where no reader sees them. Returns how many frames were appended.
fn unseen_commit(path: &Path, psow: bool, version: u32) -> Result<usize, Boxed> {
    let twin_root = tempfile::tempdir()?;
    let twin = twin_root.path().join("store.db");
    std::fs::copy(path, &twin)?;
    std::fs::copy(sidecar(path, "-wal"), sidecar(&twin, "-wal"))?;
    let conn = plain(&twin, psow)?;
    conn.execute_batch(&format!("PRAGMA user_version = {version};"))?;
    drop(conn);
    let original = std::fs::read(sidecar(path, "-wal"))?;
    let grown = std::fs::read(sidecar(&twin, "-wal"))?;
    assert!(
        grown.starts_with(&original),
        "the twin's log restarted instead of growing"
    );
    assert_eq!(
        std::fs::read(&twin)?,
        std::fs::read(path)?,
        "the twin checkpointed"
    );
    let gained = grown.get(original.len()..).ok_or("the twin's log shrank")?;
    std::fs::OpenOptions::new()
        .append(true)
        .open(sidecar(path, "-wal"))?
        .write_all(gained)?;
    Ok(gained.len() / frame_len(&grown))
}

fn be(bytes: &[u8], at: usize) -> u32 {
    let mut word = [0; 4];
    word.copy_from_slice(&bytes[at..at + 4]);
    u32::from_be_bytes(word)
}

fn page_size(wal: &[u8]) -> usize {
    usize::try_from(be(wal, 8)).unwrap_or(4096)
}

fn frame_len(wal: &[u8]) -> usize {
    FRAME_HEADER + page_size(wal)
}

fn checksum(big_endian: bool, data: &[u8], (mut s0, mut s1): (u32, u32)) -> (u32, u32) {
    for pair in data.chunks_exact(8) {
        let word = |at: usize| {
            let mut bytes = [0; 4];
            bytes.copy_from_slice(&pair[at..at + 4]);
            if big_endian {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        s0 = s0.wrapping_add(word(0)).wrapping_add(s1);
        s1 = s1.wrapping_add(word(4)).wrapping_add(s0);
    }
    (s0, s1)
}

/// The frames of `wal` whose salts and checksums chain from its header, and
/// the running checksum after the last of them.
fn chain(wal: &[u8]) -> (Vec<FrameAt>, (u32, u32)) {
    let big_endian = be(wal, 0) & 1 == 1;
    let mut sum = (be(wal, 24), be(wal, 28));
    let len = frame_len(wal);
    let mut frames = Vec::new();
    let mut at = WAL_HEADER;
    while at + len <= wal.len() {
        let frame = &wal[at..at + len];
        if frame[8..16] != wal[16..24] {
            break;
        }
        let next = checksum(
            big_endian,
            &frame[FRAME_HEADER..],
            checksum(big_endian, &frame[..8], sum),
        );
        if next != (be(frame, 16), be(frame, 20)) {
            break;
        }
        sum = next;
        frames.push(FrameAt {
            at,
            page: be(frame, 0),
            commit: be(frame, 4),
        });
        at += len;
    }
    (frames, sum)
}

/// Append to the log at `path` a frame of `page` with `data`, committing a
/// database of `commit` pages (zero: not a commit), with a checksum that
/// continues the chain, cut to the chain's end first.
fn append_frame(path: &Path, page: u32, commit: u32, data: &[u8]) -> TestResult {
    append_frame_salted(path, page, commit, data, None)
}

/// [`append_frame`] with `salts` in place of the header's, when given.
fn append_frame_salted(
    path: &Path,
    page: u32,
    commit: u32,
    data: &[u8],
    salts: Option<&[u8]>,
) -> TestResult {
    let wal = std::fs::read(path)?;
    let (frames, sum) = chain(&wal);
    let end = frames
        .last()
        .map_or(WAL_HEADER, |last| last.at + frame_len(&wal));
    let big_endian = be(&wal, 0) & 1 == 1;
    let mut head = Vec::new();
    head.extend_from_slice(&page.to_be_bytes());
    head.extend_from_slice(&commit.to_be_bytes());
    let sum = checksum(big_endian, data, checksum(big_endian, &head, sum));
    head.extend_from_slice(salts.unwrap_or(&wal[16..24]));
    head.extend_from_slice(&sum.0.to_be_bytes());
    head.extend_from_slice(&sum.1.to_be_bytes());
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_len(u64::try_from(end)?)?;
    file.seek(SeekFrom::End(0))?;
    file.write_all(&head)?;
    file.write_all(data)?;
    Ok(())
}

/// The page bytes of the frame at `frame`.
fn frame_data(wal: &[u8], frame: FrameAt) -> Vec<u8> {
    wal[frame.at + FRAME_HEADER..frame.at + frame_len(wal)].to_vec()
}

/// Set the `user_version` in a first page's bytes.
fn with_version(mut page: Vec<u8>, version: u32) -> Vec<u8> {
    page[60..64].copy_from_slice(&version.to_be_bytes());
    page
}

/// How many frames SQLite's own recovery accepts from the database at
/// `path`: a copy of the main file and the `-wal`, opened afresh.
fn recovered_frames(path: &Path) -> Result<i64, Boxed> {
    let root = tempfile::tempdir()?;
    let copy = root.path().join("store.db");
    std::fs::copy(path, &copy)?;
    std::fs::copy(sidecar(path, "-wal"), sidecar(&copy, "-wal"))?;
    let conn = Connection::open(&copy)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    Ok(conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| row.get(1))?)
}

/// Set the `user_version` the main file at `path` records.
fn edit_main_version(path: &Path, version: u32) -> TestResult {
    let mut file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.seek(SeekFrom::Start(60))?;
    file.write_all(&version.to_be_bytes())?;
    Ok(())
}

// --- The commit and publish boundary ---------------------------------------

#[test]
fn an_unseen_newer_commit_is_unsettled_naming_both_bounds() -> TestResult {
    for psow in [true, false] {
        let store = Store::held(psow)?;
        let frames = unseen_commit(&store.path, psow, 3)?;
        if psow {
            assert_eq!(frames, 1, "one frame for a version-only commit");
        } else {
            assert!(frames >= 2, "without psow the commit is padded: {frames}");
        }
        assert_eq!(readers_see(&store.path)?, 1, "psow {psow}");
        check(&store.db(), &Outcome::Unsettled { low: 1, high: 3 })?;

        let err = store.db().preflight().err().ok_or("no refusal")?;
        assert_eq!(err.kind(), Kind::Incompatible);
        let message = err.to_string();
        for needed in [
            "may not have taken effect yet",
            "uncertain",
            "schema version 3",
            "may still see version 1",
            "up to 2",
            "nothing was written",
        ] {
            assert!(message.contains(needed), "{needed:?} in {message}");
        }
    }
    Ok(())
}

#[test]
fn an_unseen_compatible_commit_is_ok() -> TestResult {
    for psow in [true, false] {
        let store = Store::held(psow)?;
        unseen_commit(&store.path, psow, 2)?;
        assert_eq!(readers_see(&store.path)?, 1);
        check(&store.db(), &Outcome::Ok)?;
        // The walk did read the unseen frame: an older build is unsettled.
        assert!(matches!(
            Db::new(&store.path, OLDER).preflight(),
            Err(Error::Unsettled {
                low: 1,
                high: 2,
                supported: 1,
                ..
            })
        ));
    }
    Ok(())
}

#[test]
fn an_unseen_commit_that_a_writer_overwrites_is_ok() -> TestResult {
    for psow in [true, false] {
        let store = Store::held(psow)?;
        unseen_commit(&store.path, psow, 3)?;
        assert_eq!(readers_see(&store.path)?, 1);
        store.holder()?.execute("INSERT INTO t VALUES (2)", [])?;
        assert_eq!(readers_see(&store.path)?, 1);
        check(&store.db(), &Outcome::Ok)?;
    }
    Ok(())
}

#[test]
fn an_unseen_newer_commit_that_recovery_accepts_was_refused() -> TestResult {
    for psow in [true, false] {
        let store = Store::empty()?;
        let psow_flag = if psow { "1" } else { "0" };
        let env = [
            (DB_ENV, store.path.as_os_str()),
            (PSOW_ENV, std::ffi::OsStr::new(psow_flag)),
        ];
        let holder = child::Owned::spawn("child_holds_the_store", &env)?;
        holder.wait_for(READY, Instant::now() + child::READY_WAIT)?;
        unseen_commit(&store.path, psow, 3)?;
        assert_eq!(readers_see(&store.path)?, 1, "psow {psow}");
        check(&store.db(), &Outcome::Unsettled { low: 1, high: 3 })?;

        // The process holding the database dies: the next connection's
        // recovery accepts the frame, and readers see the newer version.
        drop(holder);
        assert_eq!(readers_see(&store.path)?, 3, "psow {psow}");
    }
    Ok(())
}

#[test]
fn real_commits_after_a_visible_newer_version_are_not_taken_for_repeats() -> TestResult {
    let store = Store::held(false)?;
    let holder = store.holder()?;
    holder.execute_batch("PRAGMA user_version = 3;")?;
    holder.execute("INSERT INTO t VALUES (2)", [])?;
    holder.execute("INSERT INTO t VALUES (3)", [])?;
    let wal = std::fs::read(store.wal())?;
    let (frames, _) = chain(&wal);
    let last: Vec<u32> = frames
        .iter()
        .rev()
        .take(4)
        .map(|frame| frame.page)
        .collect();
    assert_eq!(
        last,
        [2, 2, 2, 2],
        "two single-page commits, each padded: {frames:?}"
    );
    check(&store.db(), &Outcome::Incompatible(3))
}

#[test]
fn a_byte_identical_real_commit_takes_the_conservative_side() -> TestResult {
    let store = Store::held(true)?;
    store.holder()?.execute_batch("PRAGMA user_version = 3;")?;
    assert_eq!(readers_see(&store.path)?, 3);
    let wal = std::fs::read(store.wal())?;
    let (frames, _) = chain(&wal);
    let last = *frames.last().ok_or("no frame")?;
    assert_eq!(last.page, 1);
    // A real commit of one frame, the same page, size and bytes.
    append_frame(
        &store.wal(),
        last.page,
        last.commit,
        &frame_data(&wal, last),
    )?;
    assert_eq!(
        recovered_frames(&store.path)?,
        i64::try_from(frames.len() + 1)?,
        "SQLite's recovery accepts the frame the test wrote"
    );
    check(&store.db(), &Outcome::Unsettled { low: 1, high: 3 })
}

#[test]
fn a_newer_migration_as_the_last_commit_is_unsettled_until_the_next() -> TestResult {
    // The migration is the last commit, fully visible.
    let store = Store::empty()?;
    let newer = Db::new(&store.path, NEWER).open_writer()?.into_connection();
    newer.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    assert_eq!(readers_see(&store.path)?, 3);
    check(&store.db(), &Outcome::Unsettled { low: 2, high: 3 })?;

    // One more commit settles it.
    newer.execute("INSERT INTO w VALUES (1)", [])?;
    check(&store.db(), &Outcome::Incompatible(3))?;
    drop(newer);

    // So does a checkpoint, with or without one more commit.
    let store = Store::empty()?;
    let newer = Db::new(&store.path, NEWER).open_writer()?.into_connection();
    newer.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    let (busy, _, _): (i64, i64, i64) =
        newer.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    assert_eq!(busy, 0);
    check(&store.db(), &Outcome::Incompatible(3))?;
    Ok(())
}

#[test]
fn a_newer_version_in_the_main_file_is_incompatible() -> TestResult {
    let store = Store::empty()?;
    Db::new(&store.path, NEWER).write(|_| Ok::<_, Error>(()))?;
    Db::new(&store.path, NEWER).checkpoint_truncate()?;
    check(&store.db(), &Outcome::Incompatible(3))?;
    let err = store.db().preflight().err().ok_or("no refusal")?;
    assert_eq!(err.kind(), Kind::Incompatible);
    Ok(())
}

// --- The log ---------------------------------------------------------------

#[test]
fn a_compatible_version_only_in_the_log_is_ok_with_or_without_the_shm() -> TestResult {
    let store = Store::empty()?;
    let writer = this(&store.path).open_writer()?.into_connection();
    writer.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    drop(writer);
    check(&store.db(), &Outcome::Ok)?;
    // The version came from the log: the main file is still at 1.
    assert!(matches!(
        Db::new(&store.path, OLDER).preflight(),
        Err(Error::Unsettled {
            low: 1,
            high: 2,
            ..
        })
    ));

    std::fs::remove_file(sidecar(&store.path, "-shm"))?;
    check(&store.db(), &Outcome::Ok)?;
    assert_eq!(names(store.root.path())?, ["store.db", "store.db-wal"]);
    Ok(())
}

#[test]
fn frames_of_an_earlier_run_of_the_log_are_not_read() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    this(&path).write(|_| Ok::<_, Error>(()))?;
    this(&path).checkpoint_truncate()?;
    let conn = plain(&path, true)?;
    for value in 0..20 {
        conn.execute("INSERT INTO t VALUES (?1)", [value])?;
    }
    conn.execute_batch("PRAGMA user_version = 3;")?;
    let (busy, log, done): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    assert_eq!((busy, log), (0, done), "every frame checkpointed");
    // The next write restarts the log over the frames of the first run.
    conn.execute("UPDATE t SET v = v + 1 WHERE rowid = 1", [])?;
    drop(conn);
    // The main file back at a compatible version, as the run behind it
    // never recorded.
    edit_main_version(&path, 2)?;

    let wal = std::fs::read(sidecar(&path, "-wal"))?;
    let (frames, _) = chain(&wal);
    assert!(!frames.is_empty() && frames.iter().all(|frame| frame.page != 1));
    let len = frame_len(&wal);
    let stale_newer = (frames.len()..(wal.len() - WAL_HEADER) / len).any(|index| {
        let at = WAL_HEADER + index * len;
        be(&wal, at) == 1
            && be(&wal, at + FRAME_HEADER + 60) == 3
            && wal[at + 8..at + 16] != wal[16..24]
    });
    assert!(
        stale_newer,
        "the earlier run's newer first page is still there"
    );
    check(&this(&path), &Outcome::Ok)?;

    // A frame of the earlier run whose checksum continues this run's chain:
    // only its salts tell it apart, and neither SQLite nor the call reads it.
    let at = WAL_HEADER + frames.len() * len;
    let old_salts = wal[at + 8..at + 16].to_vec();
    assert_ne!(old_salts, wal[16..24]);
    let first_page = std::fs::read(&path)?[..page_size(&wal)].to_vec();
    let recovered = recovered_frames(&path)?;
    append_frame_salted(
        &sidecar(&path, "-wal"),
        1,
        u32::try_from(std::fs::metadata(&path)?.len() / u64::try_from(page_size(&wal))?)?,
        &with_version(first_page, 3),
        Some(&old_salts),
    )?;
    assert_eq!(recovered_frames(&path)?, recovered);
    check(&this(&path), &Outcome::Ok)
}

#[test]
fn an_uncommitted_newer_version_is_ok() -> TestResult {
    let store = Store::held(true)?;
    let before = recovered_frames(&store.path)?;
    let page = std::fs::read(&store.path)?[..4096].to_vec();
    append_frame(&store.wal(), 1, 0, &with_version(page, 3))?;
    assert_eq!(recovered_frames(&store.path)?, before);
    check(&store.db(), &Outcome::Ok)
}

#[test]
fn a_cut_or_broken_last_frame_is_not_read() -> TestResult {
    // Cut short.
    let store = Store::held(true)?;
    unseen_commit(&store.path, true, 3)?;
    let len = std::fs::metadata(store.wal())?.len();
    std::fs::OpenOptions::new()
        .write(true)
        .open(store.wal())?
        .set_len(len - 100)?;
    check(&store.db(), &Outcome::Ok)?;

    // A wrong checksum.
    let store = Store::held(true)?;
    unseen_commit(&store.path, true, 3)?;
    let wal = std::fs::read(store.wal())?;
    let (frames, _) = chain(&wal);
    let last = frames.last().ok_or("no frame")?;
    assert_eq!(last.page, 1);
    let mut file = std::fs::OpenOptions::new().write(true).open(store.wal())?;
    file.seek(SeekFrom::Start(u64::try_from(last.at + 16)?))?;
    file.write_all(&(be(&wal, last.at + 16) ^ 1).to_be_bytes())?;
    drop(file);
    check(&store.db(), &Outcome::Ok)
}

#[test]
fn missing_sidecars_are_decided_from_the_main_file() -> TestResult {
    for missing in [&["-wal"][..], &["-shm"], &["-wal", "-shm"]] {
        for (migrations, expected) in [(THIS, Outcome::Ok), (NEWER, Outcome::Incompatible(3))] {
            let root = tempfile::tempdir()?;
            let path = root.path().join("store.db");
            Db::new(&path, migrations).write(|_| Ok::<_, Error>(()))?;
            Db::new(&path, migrations).checkpoint_truncate()?;
            for suffix in missing {
                std::fs::remove_file(sidecar(&path, suffix))?;
            }
            let left = names(root.path())?;
            check(&this(&path), &expected)?;
            assert_eq!(names(root.path())?, left, "{missing:?}: no file created");
        }
    }
    Ok(())
}

#[test]
fn no_database_or_an_empty_file_is_ok_and_creates_nothing() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    check(&this(&path), &Outcome::Ok)?;
    assert!(names(root.path())?.is_empty());
    // A directory that does not exist yet.
    assert_eq!(
        outcome(this(&root.path().join("absent").join("store.db")).preflight()),
        Outcome::Ok
    );
    assert!(names(root.path())?.is_empty());

    std::fs::write(&path, b"")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    check(&this(&path), &Outcome::Ok)?;
    assert_eq!(names(root.path())?, ["store.db"]);
    Ok(())
}

#[test]
fn a_file_that_is_not_a_database_is_corrupt() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    std::fs::write(&path, vec![0x5a; 8192])?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    check(&this(&path), &Outcome::Corrupt)
}

/// A store of several pages whose rows, and the steps past version 1 that
/// `migrations` has, are in its log, and the bytes its main file has once a
/// checkpoint has copied them.
fn grown(migrations: &'static [Step]) -> Result<(Store, Vec<u8>), Boxed> {
    let store = Store::empty()?;
    let db = Db::new(&store.path, migrations);
    let conn = db.open_writer()?.into_connection();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.execute(
        "WITH RECURSIVE n (v) AS (SELECT 1 UNION ALL SELECT v + 1 FROM n WHERE v < 5000)
         INSERT INTO t SELECT v FROM n",
        [],
    )?;
    drop(conn);
    let twin = tempfile::tempdir()?;
    let copy = twin.path().join("store.db");
    std::fs::copy(&store.path, &copy)?;
    std::fs::copy(store.wal(), sidecar(&copy, "-wal"))?;
    Db::new(&copy, migrations).checkpoint_truncate()?;
    let after = std::fs::read(&copy)?;
    assert!(after.len() > std::fs::read(&store.path)?.len() + 4 * PAGE);
    Ok((store, after))
}

/// The store's main file as a checkpoint leaves it that stops after `pages`.
fn stop_the_checkpoint(store: &Store, after: &[u8], pages: usize) -> TestResult {
    let before = std::fs::read(&store.path)?;
    let mut main = after[..pages * PAGE].to_vec();
    main.extend(before.get(pages * PAGE..).unwrap_or_default());
    std::fs::write(&store.path, main)?;
    Ok(())
}

#[test]
fn a_checkpoint_stopped_after_any_page_leaves_a_compatible_store_ok() -> TestResult {
    let pages = grown(THIS)?.1.len() / PAGE;
    for copied in 0..=pages {
        for shm in [true, false] {
            let (store, after) = grown(THIS)?;
            stop_the_checkpoint(&store, &after, copied)?;
            if !shm {
                std::fs::remove_file(sidecar(&store.path, "-shm"))?;
            }
            check(&store.db(), &Outcome::Ok)
                .map_err(|error| format!("{copied} of {pages} pages, -shm {shm}: {error}"))?;
            let rows: i64 = store
                .db()
                .read()?
                .query_row("SELECT count(*) FROM t", [], |row| row.get(0))?;
            assert_eq!(rows, 5000, "{copied} of {pages} pages");
        }
    }
    Ok(())
}

#[test]
fn a_checkpoint_stopped_after_any_page_never_hides_a_newer_store() -> TestResult {
    let pages = grown(NEWER)?.1.len() / PAGE;
    for copied in 0..=pages {
        let (store, after) = grown(NEWER)?;
        stop_the_checkpoint(&store, &after, copied)?;
        // The rows came after the step, so every reader sees version 3.
        check(&store.db(), &Outcome::Incompatible(3))
            .map_err(|error| format!("{copied} of {pages} pages: {error}"))?;
    }
    Ok(())
}

#[test]
fn a_checkpoint_stopped_after_a_newer_migration_as_the_last_commit_is_never_ok() -> TestResult {
    let (store, _) = grown(THIS)?;
    // The migration is the log's last transaction: nothing was committed after it.
    let conn = Db::new(&store.path, NEWER).open_writer()?.into_connection();
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    drop(conn);
    let log = std::fs::read(store.wal())?;
    let before = std::fs::read(&store.path)?;
    let twin = tempfile::tempdir()?;
    let copy = twin.path().join("store.db");
    std::fs::write(&copy, &before)?;
    std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o600))?;
    std::fs::write(sidecar(&copy, "-wal"), &log)?;
    std::fs::set_permissions(
        sidecar(&copy, "-wal"),
        std::fs::Permissions::from_mode(0o600),
    )?;
    Db::new(&copy, NEWER).checkpoint_truncate()?;
    let after = std::fs::read(&copy)?;
    let pages = after.len() / PAGE;
    for copied in 0..=pages {
        std::fs::write(&store.path, &before)?;
        stop_the_checkpoint(&store, &after, copied)?;
        // Once the first page is copied and the file is whole, it names version 3 itself.
        let expected = if copied == pages {
            Outcome::Incompatible(3)
        } else {
            Outcome::Unsettled { low: 2, high: 3 }
        };
        check(&store.db(), &expected)
            .map_err(|error| format!("{copied} of {pages} pages: {error}"))?;
    }
    Ok(())
}

#[test]
fn a_main_file_the_log_cannot_complete_is_corrupt() -> TestResult {
    // Cut short with nothing in the log.
    let (store, after) = grown(THIS)?;
    std::fs::write(&store.path, &after[..2 * PAGE])?;
    std::fs::write(store.wal(), b"")?;
    check(&store.db(), &Outcome::Corrupt)?;
    // No database, whatever the log holds.
    let (store, _) = grown(THIS)?;
    std::fs::write(&store.path, vec![b'x'; 2 * PAGE])?;
    check(&store.db(), &Outcome::Corrupt)
}

#[test]
fn a_rollback_journal_beside_the_database_is_named() -> TestResult {
    let store = Store::empty()?;
    let journal = sidecar(&store.path, "-journal");
    std::fs::write(&journal, vec![0; 512])?;
    std::fs::set_permissions(&journal, std::fs::Permissions::from_mode(0o600))?;
    check(&store.db(), &Outcome::RollbackJournal)
}

#[test]
fn a_log_in_an_unknown_format_version_is_unavailable() -> TestResult {
    let mut store = Store::held(true)?;
    drop(store.holder.take());
    let mut wal = std::fs::read(store.wal())?;
    wal[4..8].copy_from_slice(&3_007_001u32.to_be_bytes());
    let sum = checksum(be(&wal, 0) & 1 == 1, &wal[..24], (0, 0));
    wal[24..28].copy_from_slice(&sum.0.to_be_bytes());
    wal[28..32].copy_from_slice(&sum.1.to_be_bytes());
    let mut file = std::fs::OpenOptions::new().write(true).open(store.wal())?;
    file.write_all(&wal[..32])?;
    drop(file);
    check(&store.db(), &Outcome::WalUnavailable)
}

#[test]
fn a_sidecar_open_to_others_is_refused_by_cw_fs() -> TestResult {
    let store = Store::empty()?;
    std::fs::set_permissions(store.wal(), std::fs::Permissions::from_mode(0o640))?;
    check(&store.db(), &Outcome::File)
}

#[test]
fn files_that_never_agree_are_locked_at_the_deadline() -> TestResult {
    // The main file claims a version above every first page in the log, as
    // no state of a database can: every read is taken for a moved one.
    let store = Store::empty()?;
    let writer = this(&store.path).open_writer()?.into_connection();
    writer.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    drop(writer);
    edit_main_version(&store.path, 3)?;
    let db = store.db().lock_wait(Duration::from_millis(100));
    let started = Instant::now();
    let err = db.preflight().err().ok_or("no refusal")?;
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert!(matches!(err, Error::Locked { .. }), "{err:?}");
    assert_eq!(err.kind(), Kind::Busy);
    check(&db, &Outcome::Locked)
}

// --- Writes and races ------------------------------------------------------

#[test]
fn a_tool_that_removes_both_sidecars_while_the_call_runs_never_unsettles_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    this(&path).write(|_| Ok::<_, Error>(()))?;
    let db = this(&path).lock_wait(Duration::from_secs(10));
    let env = [(DB_ENV, path.as_os_str())];
    let mut cycles = child::Owned::spawn("child_opens_commits_and_closes", &env)?;
    cycles.wait_for(READY, Instant::now() + child::READY_WAIT)?;
    let mut calls = 0u32;
    while !cycles.exited()? {
        assert_eq!(outcome(db.preflight()), Outcome::Ok, "call {calls}");
        calls += 1;
    }
    assert!(cycles.finish(Instant::now() + Duration::from_secs(10))?);
    assert!(calls > 0);
    assert_eq!(outcome(db.preflight()), Outcome::Ok);
    assert_eq!(names(root.path())?, ["store.db"], "after {calls} calls");
    Ok(())
}

#[test]
fn a_writer_of_this_process_keeps_its_index_and_its_next_write() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    let db = this(&path);
    let writer = db.open_writer()?;
    writer.execute("INSERT INTO t VALUES (1)", [])?;
    let shm = std::fs::read(sidecar(&path, "-shm"))?;
    check(&db, &Outcome::Ok)?;
    assert_eq!(std::fs::read(sidecar(&path, "-shm"))?, shm);
    writer.execute("INSERT INTO t VALUES (2)", [])?;
    drop(writer);
    db.write(|tx| {
        tx.execute("INSERT INTO t VALUES (3)", [])
            .map(|_| ())
            .map_err(|error| Error::sqlite("insert into", &path, error))
    })?;
    let count: i64 = db
        .read()?
        .query_row("SELECT count(*) FROM t", [], |row| row.get(0))?;
    assert_eq!(count, 3);
    Ok(())
}

/// Not a test: the body of the child process
/// [`an_unseen_newer_commit_that_recovery_accepts_was_refused`] starts. It
/// opens a plain connection, commits a row, says so, and holds the database
/// until it is killed or its stdin closes.
#[test]
#[ignore = "run only as a child of an_unseen_newer_commit_that_recovery_accepts_was_refused"]
fn child_holds_the_store() -> TestResult {
    use std::io::Write as _;
    let Some(path) = std::env::var_os(DB_ENV) else {
        return Ok(());
    };
    let psow = std::env::var_os(PSOW_ENV).is_none_or(|value| value == "1");
    let conn = plain(Path::new(&path), psow)?;
    conn.execute("INSERT INTO t VALUES (7)", [])?;
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}")?;
    out.flush()?;
    drop(out);
    child::until_stdin_closes()?;
    drop(conn);
    Ok(())
}

/// Not a test: the body of the child process
/// [`a_tool_that_removes_both_sidecars_while_the_call_runs_never_unsettles_it`]
/// starts. [`CYCLES`] times, it opens a default connection, which keeps no
/// log file, commits a row and closes, removing the `-wal` and the `-shm`.
#[test]
#[ignore = "run only as a child of \
    a_tool_that_removes_both_sidecars_while_the_call_runs_never_unsettles_it"]
fn child_opens_commits_and_closes() -> TestResult {
    use std::io::Write as _;
    let Some(path) = std::env::var_os(DB_ENV) else {
        return Ok(());
    };
    let mut out = std::io::stdout().lock();
    writeln!(out, "{READY}")?;
    out.flush()?;
    drop(out);
    for value in 0..CYCLES {
        let conn = Connection::open(Path::new(&path))?;
        conn.execute("INSERT INTO t VALUES (?1)", [value])?;
        drop(conn);
        std::thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}
