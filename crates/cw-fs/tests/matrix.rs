//! Seeded runs of concurrent and interrupted writers, through the public API.
//!
//! The seed draws payload sizes and when a writing process is ended. A
//! failure prints it; set `CW_FS_SEED` to draw the same values again. The
//! interleaving of threads and processes is the host's, so a seed does not
//! replay one.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "matrix fixture: reads the seed and the child's order from the environment and \
        inspects raw entries, names and modes"
)]

use cw_fs::{
    Cap, Error, Lock, PublishError, create_new, create_private_dir, read, read_consistent,
    stage_copy, write_atomic,
};
use std::io::{self, BufRead as _, BufReader, Write as _};
use std::num::NonZeroUsize;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const SEED: u64 = 0x39107;

/// The payload sizes a write draws from.
const SIZES: [usize; 4] = [0, 1, 4096, 100_000];

/// The most any payload takes.
const CAP: Cap = Cap::bytes(100_000);

/// Names the directory a child of this test binary is to write in.
const CHILD_DIR: &str = "CW_FS_MATRIX_DIR";

/// What the child prints once its first generation is published.
const READY: &str = "cw-fs-matrix-child-writes";

/// The files of a tree, each of which carries the generation.
const FILES: [&str; 3] = ["first", "nested/second", "nested/third"];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `SplitMix64`.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^= value >> 31;
        usize::try_from(value % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }
}

/// The seed, printed as it is drawn: the harness shows that only for a test
/// that fails.
#[expect(
    clippy::print_stderr,
    reason = "a failed run must say how to draw it again"
)]
fn seed() -> Result<u64, std::num::ParseIntError> {
    let seed = std::env::var("CW_FS_SEED").map_or(Ok(SEED), |text| text.parse())?;
    eprintln!("CW_FS_SEED={seed}");
    Ok(seed)
}

/// A payload that says what it must hold: a tag, its size, and the tag again
/// to the end.
fn payload(tag: u8, size: usize) -> Vec<u8> {
    let mut bytes = vec![tag; size];
    let length = u64::try_from(size).unwrap_or(0).to_le_bytes();
    if let Some(head) = bytes.get_mut(1..9) {
        head.copy_from_slice(&length);
    }
    bytes
}

/// Whether `bytes` are one payload, whole.
fn is_whole(bytes: &[u8]) -> bool {
    match bytes.first() {
        Some(&tag) => bytes == payload(tag, bytes.len()),
        None => true,
    }
}

fn private_dir() -> io::Result<(tempfile::TempDir, PathBuf)> {
    let root = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = std::fs::canonicalize(root.path())?;
    Ok((root, path))
}

/// Every entry under `dir` is owner-only, and every file has one name.
fn check_private(dir: &Path) -> TestResult {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        let mode = meta.mode() & 0o7777;
        if meta.is_dir() {
            assert_eq!(mode, 0o700, "{:?}", entry.path());
            check_private(&entry.path())?;
        } else {
            assert_eq!((mode, meta.nlink()), (0o600, 1), "{:?}", entry.path());
        }
    }
    Ok(())
}

#[test]
fn a_reader_sees_only_whole_writes() -> TestResult {
    let mut draw = Draw(seed()?);
    let (_root, dir) = private_dir()?;
    let path = dir.join("value");
    write_atomic(&path, b"")?;
    let done = AtomicBool::new(false);

    thread::scope(|scope| -> TestResult {
        let writers: Vec<_> = (1..=3_u8)
            .map(|writer| {
                let sizes: Vec<usize> = (0..8).map(|_| SIZES[draw.below(SIZES.len())]).collect();
                let path = &path;
                scope.spawn(move || {
                    sizes
                        .into_iter()
                        .try_for_each(|size| write_atomic(path, &payload(writer, size)))
                })
            })
            .collect();
        let reader = scope.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                let bytes = read(&path, CAP)?;
                assert!(is_whole(&bytes), "a mixed or short read");
            }
            Ok::<_, Error>(())
        });
        let written: Vec<_> = writers
            .into_iter()
            .map(thread::ScopedJoinHandle::join)
            .collect();
        done.store(true, Ordering::SeqCst);
        for result in written {
            result.map_err(|_| "a writer panicked")??;
        }
        reader
            .join()
            .map_err(|_| "the reader saw a broken write")??;
        Ok(())
    })?;
    check_private(&dir)
}

#[test]
fn one_of_several_creators_wins() -> TestResult {
    let mut draw = Draw(seed()?);
    let (_root, dir) = private_dir()?;

    for round in 0..6 {
        let path = dir.join(format!("value-{round}"));
        let size = SIZES[1 + draw.below(SIZES.len() - 1)];
        let results: Vec<_> = thread::scope(|scope| {
            let creators: Vec<_> = (1..=4_u8)
                .map(|tag| {
                    let path = &path;
                    scope.spawn(move || (tag, create_new(path, &payload(tag, size))))
                })
                .collect();
            creators
                .into_iter()
                .map(thread::ScopedJoinHandle::join)
                .collect()
        });
        let mut winners = Vec::new();
        for result in results {
            match result.map_err(|_| "a creator panicked")? {
                (tag, Ok(())) => winners.push(tag),
                (_, Err(Error::Io { source, .. })) => {
                    assert_eq!(source.kind(), io::ErrorKind::AlreadyExists);
                }
                (_, Err(other)) => return Err(other.into()),
            }
        }
        assert_eq!(winners.len(), 1, "round {round}");
        assert_eq!(read(&path, CAP)?, payload(winners[0], size));
    }
    check_private(&dir)
}

fn plant(live: &Path, size: usize) -> Result<(), Error> {
    create_private_dir(&live.join("nested"))?;
    FILES
        .iter()
        .try_for_each(|name| write_atomic(&live.join(name), &payload(0, size)))
}

fn publish_generation(live: &Path, generation: u8, size: usize) -> TestResult {
    let stage = stage_copy(live)?;
    for name in FILES {
        write_atomic(&stage.path().join(name), &payload(generation, size))?;
    }
    stage.publish()?;
    Ok(())
}

/// The generation of each file of the tree at `live`, each file being whole.
fn generations(live: &Path) -> Result<Vec<u8>, Error> {
    FILES
        .iter()
        .map(|name| {
            let bytes = read(&live.join(name), CAP)?;
            assert!(is_whole(&bytes), "a mixed or short file");
            Ok(bytes.first().copied().unwrap_or_default())
        })
        .collect()
}

/// The one generation that `seen` is all at.
fn one(seen: &[u8]) -> u8 {
    let first = seen.first().copied().unwrap_or_default();
    assert!(
        seen.iter().all(|&tag| tag == first),
        "files of two generations: {seen:?}"
    );
    first
}

#[test]
fn a_consistent_read_sees_one_generation() -> TestResult {
    let mut draw = Draw(seed()?);
    let (_root, dir) = private_dir()?;
    let live = dir.join("live");
    let size = SIZES[1 + draw.below(SIZES.len() - 1)];
    plant(&live, size)?;
    let done = AtomicBool::new(false);
    let attempts = NonZeroUsize::new(100).ok_or("no attempts")?;

    thread::scope(|scope| -> TestResult {
        let reader = scope.spawn(|| {
            let mut newest = 0;
            while !done.load(Ordering::SeqCst) {
                // Only what a read returns is judged: an attempt that a
                // publication overtook is discarded, whatever it saw.
                match read_consistent(&live, attempts, generations) {
                    Ok(seen) => {
                        let seen = one(&seen);
                        assert!(seen >= newest, "generation {seen} after {newest}");
                        newest = seen;
                    }
                    // Every attempt was overtaken by a publication.
                    Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock => {
                    }
                    Err(other) => return Err(other),
                }
            }
            Ok(())
        });
        let _writer = Lock::acquire(&dir.join(".lock"), "matrix", Duration::ZERO)?;
        let published = (1..=6).try_for_each(|next| publish_generation(&live, next, size));
        done.store(true, Ordering::SeqCst);
        published?;
        reader.join().map_err(|_| "the reader saw a mixed tree")??;
        Ok(())
    })?;
    assert_eq!(one(&generations(&live)?), 6);
    check_private(&dir)
}

#[test]
fn a_stage_overtaken_by_another_is_not_published() -> TestResult {
    let (_root, dir) = private_dir()?;
    let live = dir.join("live");
    plant(&live, 4096)?;
    let early = stage_copy(&live)?;
    let late = stage_copy(&live)?;
    write_atomic(&early.path().join("first"), &payload(1, 1))?;
    write_atomic(&late.path().join("first"), &payload(2, 1))?;

    early.publish()?;

    assert!(matches!(
        late.publish(),
        Err(PublishError::BeforeExchange(_))
    ));
    assert_eq!(read(&live.join("first"), CAP)?, payload(1, 1));
    check_private(&dir)
}

/// The child of [`an_ended_writer_leaves_whole_state`]: publish generations
/// of a file and a tree until it is ended.
#[test]
fn matrix_child_writer() -> TestResult {
    let Some(dir) = std::env::var_os(CHILD_DIR).map(PathBuf::from) else {
        return Ok(());
    };
    let live = dir.join("live");
    let _writer = Lock::acquire(&dir.join(".lock"), "matrix child", Duration::from_secs(10))?;
    for next in 1..=200_u8 {
        write_atomic(&dir.join("value"), &payload(next, 100_000))?;
        publish_generation(&live, next, 4096)?;
        if next == 1 {
            let mut out = io::stdout().lock();
            writeln!(out, "{READY}")?;
            out.flush()?;
        }
    }
    thread::sleep(Duration::from_secs(30));
    Ok(())
}

#[test]
fn an_ended_writer_leaves_whole_state() -> TestResult {
    let mut draw = Draw(seed()?);

    for _ in 0..6 {
        let (_root, dir) = private_dir()?;
        let live = dir.join("live");
        plant(&live, 4096)?;
        write_atomic(&dir.join("value"), &payload(0, 100_000))?;

        // Under a permissive mask, so the modes are the crate's own.
        let mut child = Command::new("/bin/sh")
            .args(["-c", "umask 000; exec \"$@\"", "sh"])
            .arg(std::env::current_exe()?)
            .args(["--exact", "matrix_child_writer", "--nocapture"])
            .env(CHILD_DIR, &dir)
            .stdout(Stdio::piped())
            .spawn()?;
        let wait = Duration::from_millis(u64::try_from(draw.below(60))?);
        let ready = child.stdout.take().is_some_and(|out| {
            BufReader::new(out)
                .lines()
                .map_while(Result::ok)
                .any(|line| line.contains(READY))
        });
        thread::sleep(wait);
        child.kill()?;
        child.wait()?;
        assert!(ready, "the child ended before it wrote");

        let value = read(&dir.join("value"), CAP)?;
        assert!(value.len() == 100_000 && is_whole(&value), "a torn file");
        one(&generations(&live)?);
        for entry in std::fs::read_dir(&dir)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            assert!(
                ["live", "value", ".lock"].contains(&name.as_str())
                    || name.starts_with(".cw-fs-tmp-")
                    || name.starts_with(".cw-fs-stage-"),
                "an unexpected entry: {name}"
            );
        }
        check_private(&dir)?;
        drop(Lock::acquire(&dir.join(".lock"), "after", Duration::ZERO)?);
    }
    Ok(())
}
