//! Properties of the audit log with arbitrary text in its entries, and of a
//! log cut off at any byte.
//!
//! Every run draws the same cases from a fixed seed.

#![cfg(unix)]
#![expect(
    clippy::disallowed_methods,
    reason = "integration tests cut a log inside their private directory"
)]

use cw_app::audit::{ACTOR_MAX_LEN, ACTOR_PLACEHOLDER, TARGET_MAX_LEN, TARGET_PLACEHOLDER};
use cw_app::{App, AuditLog, AuditMeta, Cap, Ctx, Error, Origin, Record, Runtime, Status, Surface};
use proptest::collection::vec;
use proptest::sample::select;
use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseResult, TestRunner};
use proptest::{prop_assert, prop_assert_eq, prop_oneof};
use std::os::unix::fs::PermissionsExt as _;
use std::time::Duration;

const SEED: u64 = 0x39110;

const CASES: u32 = 64;

const WAIT: Duration = Duration::from_secs(5);

const CAP: u64 = 1 << 20;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A mutating command whose name is also the record it acts on.
struct Notes;

impl App for Notes {
    type State = ();
    type Command = &'static str;
    type Outcome = ();
    type Error = cw_base::Error;

    fn audit(command: &&'static str) -> Option<AuditMeta> {
        Some(AuditMeta::new(command))
    }

    fn run(_: &Ctx<'_, ()>, _: &'static str) -> Result<(), cw_base::Error> {
        Ok(())
    }

    fn target(_: &()) -> Option<String> {
        Some("note-é".to_owned())
    }
}

fn check<S: Strategy>(strategy: &S, test: impl Fn(S::Value) -> TestCaseResult) {
    let mut runner = TestRunner::new(Config {
        cases: CASES,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(error) = runner.run(strategy, test) {
        panic!("property failed with seed {SEED:#x}: {error}");
    }
}

fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    let scratch = tempfile::tempdir()?;
    std::fs::set_permissions(scratch.path(), std::fs::Permissions::from_mode(0o700))?;
    Ok(scratch)
}

/// Text with control characters, line breaks, JSON syntax and identifier
/// characters mixed in.
fn text() -> impl Strategy<Value = String> {
    let special = select(vec![
        '\n', '\r', '\0', '\u{1b}', '\u{7f}', '\u{2028}', '\u{2029}', '"', '\\', '{', '}', ',',
        ':', ' ', 'a', 'Z', '9', '.', '_', '-', '@', '+', '/', '<', '>',
    ]);
    let free = vec(prop_oneof![special, proptest::char::any()], 0..24)
        .prop_map(|characters| characters.into_iter().collect());
    // Identifiers on both sides of the two length limits.
    let long = "[a-z0-9.:/_@+-]{60,132}";
    prop_oneof![4 => free, 1 => long]
}

/// What a line holds for a guarded field. The credential shapes have their
/// own tests; generated text here does not take those shapes.
fn guarded(value: &str, limit: usize, placeholder: &str) -> String {
    let identifier = !value.is_empty()
        && value.len() <= limit
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-_@+:/".contains(character));
    if identifier { value } else { placeholder }.to_owned()
}

fn read(log: &AuditLog) -> Result<Vec<Result<Record, Error>>, Error> {
    log.read(Cap::bytes(CAP))
}

/// A record to overwrite: `Record` cannot be built outside the crate.
fn seed_record() -> Result<Record, Box<dyn std::error::Error>> {
    let scratch = private_tempdir()?;
    let log = AuditLog::new(scratch.path().join("data"));
    let runtime = Runtime::new(log.root(), ());
    let origin = Origin::new(Surface::CLI, None);
    let _ = cw_app::exec::<Notes>(&runtime, &origin, "seed").settle();
    Ok(read(&log)?.pop().ok_or("no seeded record")??)
}

#[test]
fn arbitrary_text_makes_exactly_one_line_and_reads_back() -> TestResult {
    let seed = seed_record()?;
    let optional = || proptest::option::of(text());
    let fields = (
        (text(), text(), optional(), optional()),
        (optional(), optional(), optional(), optional()),
        proptest::option::of(proptest::num::u64::ANY),
    );
    check(&fields, |fields| {
        let ((at, command, surface, actor), (target, session, message, error_code), duration) =
            fields;
        let mut record = seed.clone();
        record.at = at;
        record.command = command;
        record.surface = surface;
        record.self_reported_actor = actor;
        record.target = target;
        record.instruction_session = session;
        record.instruction_message = message;
        record.error_code = error_code;
        record.duration_ms = duration;
        record.status = Status::Failure;

        let scratch = private_tempdir()?;
        let log = AuditLog::new(scratch.path().join("data"));
        prop_assert!(log.append(&record, WAIT).is_ok());
        prop_assert!(log.append(&record, WAIT).is_ok());

        let bytes = std::fs::read(log.path())?;
        prop_assert_eq!(bytes.iter().filter(|&&byte| byte == b'\n').count(), 2);
        prop_assert_eq!(bytes.last(), Some(&b'\n'));
        prop_assert!(!bytes.contains(&b'\r'));

        let mut expected = record;
        expected.self_reported_actor = expected
            .self_reported_actor
            .map(|actor| guarded(&actor, ACTOR_MAX_LEN, ACTOR_PLACEHOLDER));
        for id in [
            &mut expected.target,
            &mut expected.instruction_session,
            &mut expected.instruction_message,
        ] {
            *id = id
                .take()
                .map(|id| guarded(&id, TARGET_MAX_LEN, TARGET_PLACEHOLDER));
        }
        let records = read(&log);
        prop_assert!(records.is_ok(), "{records:?}");
        let records: Vec<_> = records.into_iter().flatten().collect();
        prop_assert_eq!(records.len(), 2, "{:?}", records);
        for found in records {
            prop_assert!(
                matches!(&found, Ok(found) if *found == expected),
                "{found:?}"
            );
        }
        Ok(())
    });
    Ok(())
}

#[test]
fn a_log_cut_at_any_byte_reads_its_whole_lines() -> TestResult {
    let scratch = private_tempdir()?;
    let source = AuditLog::new(scratch.path().join("data"));
    let runtime = Runtime::new(source.root(), ());
    let origin = Origin::new(Surface::MCP, Some("agent".to_owned()));
    for command in ["note add é", "note \n edit"] {
        let _ = cw_app::exec::<Notes>(&runtime, &origin, command).settle();
    }
    let mut extra = seed_record()?;
    extra.command = "direct".to_owned();
    source.append(&extra, WAIT)?;
    let finished = read(&source)?.into_iter().collect::<Result<Vec<_>, _>>()?;
    let bytes = std::fs::read(source.path())?;
    // Two pairs and one standalone line.
    let ends: Vec<_> = bytes
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| byte == b'\n')
        .map(|(index, _)| index + 1)
        .collect();
    assert_eq!(ends.len(), 5);

    let cut_scratch = private_tempdir()?;
    let log = AuditLog::new(cut_scratch.path().join("data"));
    cw_fs::create_private_dir(log.root())?;
    cw_fs::append(&log.path(), b"")?;
    for cut in 0..=bytes.len() {
        std::fs::write(log.path(), &bytes[..cut])?;
        let whole = ends.iter().filter(|&&end| end <= cut).count();

        let found = read(&log)?.into_iter().collect::<Result<Vec<_>, _>>()?;
        assert_eq!(found.len(), whole.div_ceil(2), "cut at byte {cut}");
        for (index, record) in found.iter().enumerate() {
            let started_only = index < 2 && whole == 2 * index + 1;
            if started_only {
                assert_eq!(record.status, Status::Unknown, "cut at byte {cut}");
                assert_eq!(record.command, finished[index].command);
                assert_eq!(record.duration_ms, None);
            } else {
                assert_eq!(*record, finished[index], "cut at byte {cut}");
            }
        }
    }
    Ok(())
}

#[test]
fn an_append_after_a_cut_keeps_its_record_whole() -> TestResult {
    let mut first = seed_record()?;
    first.command = "first".to_owned();
    let mut second = first.clone();
    second.command = "second".to_owned();
    let scratch = private_tempdir()?;
    let source = AuditLog::new(scratch.path().join("data"));
    source.append(&first, WAIT)?;
    let line = std::fs::read(source.path())?;

    check(&(0..line.len()), |cut| {
        let scratch = private_tempdir()?;
        let log = AuditLog::new(scratch.path().join("data"));
        prop_assert!(log.append(&first, WAIT).is_ok());
        std::fs::write(log.path(), &line[..cut])?;
        prop_assert!(log.append(&second, WAIT).is_ok());
        let records = read(&log);
        prop_assert!(records.is_ok(), "{records:?}");
        let mut records: Vec<_> = records.into_iter().flatten().collect();
        let last = records.pop();
        prop_assert!(
            matches!(&last, Some(Ok(found)) if *found == second),
            "{last:?}"
        );
        // The closed fragment is one reported line, or the whole first record
        // when only its line break was lost.
        let lost_break_only = cut + 1 == line.len();
        match records.as_slice() {
            [] => prop_assert_eq!(cut, 0),
            [Err(Error::Corrupt { line: 1, .. })] => prop_assert!(!lost_break_only),
            [Ok(found)] => {
                prop_assert!(lost_break_only);
                prop_assert_eq!(found, &first);
            }
            other => prop_assert!(false, "{other:?}"),
        }
        Ok(())
    });
    Ok(())
}
