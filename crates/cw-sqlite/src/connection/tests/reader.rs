//! Deterministic retry checks for `open_strict` stamp-change detection.

use std::cell::Cell;
use std::time::{Duration, SystemTime};

use crate::connection::deadline::Deadline;
use crate::connection::file::sidecar;
use crate::connection::reader::{open_strict, open_strict_with};
use crate::error::Error;

const EXPECTED_LOOKS: u32 = 3;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Guards the strict-read invariant that a changing stamp between samples
/// retries and falls back to `WalUnavailable` after exactly three looks.
/// Runs synchronously with no worker thread so shutdown is trivially bounded
/// even if an assertion fails.
#[expect(
    clippy::disallowed_types,
    reason = "strict-read retry fixture opens the main file to advance its mtime between samples"
)]
#[test]
fn a_strict_read_of_files_that_keep_changing_falls_back_after_three_looks() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = root.path().join("store.db");
    cw_fs::create_new(&path, &b"not a database\n".repeat(400))?;

    // Baseline: with no change between samples, the damaged file is Corrupt.
    let stable = open_strict(&path, &[], Deadline::after(Duration::from_secs(5)))
        .err()
        .ok_or("a damaged database without its log was read strictly")?;
    assert!(matches!(stable, Error::Corrupt { .. }), "{stable:?}");

    let file = std::fs::File::options().write(true).open(&path)?;
    let initial = file.metadata()?.modified()?;
    let base_secs = initial
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let looks = Cell::new(0u32);
    let mut previous = initial;

    let result = open_strict_with(&path, &[], Deadline::after(Duration::from_secs(5)), || {
        let look = looks.get() + 1;
        looks.set(look);
        assert!(
            look <= EXPECTED_LOOKS,
            "strict read retried past {EXPECTED_LOOKS} looks (look {look})"
        );
        // Whole 2-second steps ensure every filesystem records a new stamp.
        let target = SystemTime::UNIX_EPOCH + Duration::from_secs(base_secs + u64::from(look) * 2);
        file.set_modified(target).expect("advance mtime");
        let observed = file
            .metadata()
            .expect("read updated metadata")
            .modified()
            .expect("read updated mtime");
        assert_eq!(observed, target, "mtime did not advance on look {look}");
        assert_ne!(observed, previous, "mtime did not change on look {look}");
        previous = observed;
    });

    assert_eq!(looks.get(), EXPECTED_LOOKS);
    let err = result
        .err()
        .ok_or("a strict read succeeded on changing files")?;
    let Error::WalUnavailable {
        path: reported,
        missing,
        source,
    } = err
    else {
        return Err(
            format!("expected WalUnavailable after {EXPECTED_LOOKS} looks, got {err:?}").into(),
        );
    };
    assert_eq!(reported, path);
    assert_eq!(
        missing,
        vec![sidecar(&path, "-wal"), sidecar(&path, "-shm")]
    );
    assert!(source.is_none());
    Ok(())
}
