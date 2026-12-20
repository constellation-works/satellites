//! Instruction IDs on the audit's started and outcome lines.

use cw_app::audit::{FORMAT, TARGET_MAX_LEN, TARGET_PLACEHOLDER};
use cw_app::{
    App, AuditLog, AuditMeta, Cap, Ctx, Item, Origin, Record, Runtime, Status, Surface, exec,
};
use cw_base::{Error, Kind};
use serde_json::Value;
use std::time::Duration;

const CAP: Cap = Cap::bytes(1 << 16);

const SESSION: &str = "session-7";

const MESSAGE: &str = "message-42";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

enum End {
    Success,
    Refusal(&'static str),
    Interrupted,
}

enum Command {
    Single {
        session: Option<String>,
        message: Option<String>,
        end: End,
    },
    ReadOnly,
    Items(Vec<Item>),
}

#[derive(Debug, thiserror::Error)]
#[error("the instruction check refused the write")]
struct Refused;

struct Instructed;

impl App for Instructed {
    type State = ();
    type Command = Command;
    type Outcome = ();
    type Error = Error;

    fn audit(command: &Command) -> Option<AuditMeta> {
        match command {
            Command::Single { .. } => Some(AuditMeta::new("note update")),
            Command::ReadOnly => None,
            Command::Items(_) => Some(AuditMeta::itemized("note batch")),
        }
    }

    fn subject(_: &Ctx<'_, ()>, _: &Command) -> Option<String> {
        Some("note-1".to_owned())
    }

    fn run(ctx: &Ctx<'_, ()>, command: Command) -> Result<(), Error> {
        match command {
            Command::Single {
                session,
                message,
                end,
            } => {
                if let Some(session) = session {
                    ctx.audit().instruction_session(&session);
                }
                if let Some(message) = message {
                    ctx.audit().instruction_message(&message);
                }
                match end {
                    End::Success => Ok(()),
                    End::Refusal(code) => Err(Error::new(Kind::Refused, code, Refused)),
                    End::Interrupted => panic!("interrupt the command before it returns"),
                }
            }
            Command::ReadOnly => {
                ctx.audit().instruction_session(SESSION);
                ctx.audit().instruction_message(MESSAGE);
                Ok(())
            }
            Command::Items(items) => {
                let _ = ctx.audit().admit(items)?;
                Ok(())
            }
        }
    }

    fn target((): &()) -> Option<String> {
        Some("note-updated".to_owned())
    }
}

fn single(session: Option<&str>, message: Option<&str>, end: End) -> Command {
    Command::Single {
        session: session.map(str::to_owned),
        message: message.map(str::to_owned),
        end,
    }
}

fn origin() -> Origin {
    Origin::new(Surface::MCP, Some("agent-7".to_owned()))
}

fn records(log: &AuditLog) -> TestResult<Vec<Record>> {
    Ok(log.read(CAP)?.into_iter().collect::<Result<_, _>>()?)
}

fn lines(log: &AuditLog) -> TestResult<Vec<Value>> {
    let bytes = cw_fs::read(&log.path(), CAP)?;
    Ok(String::from_utf8(bytes)?
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?)
}

fn ids(record: &Record) -> (Option<&str>, Option<&str>) {
    (
        record.instruction_session.as_deref(),
        record.instruction_message.as_deref(),
    )
}

/// A temporary directory that is owner-only (`0700` on Unix) whatever the umask.
#[cfg_attr(
    unix,
    expect(
        clippy::disallowed_methods,
        reason = "test fixture sets the temp root owner-only whatever the umask"
    )
)]
fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    #[cfg_attr(not(unix), allow(unused_mut, reason = "modes are Unix-only"))]
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(dir)
}

#[test]
fn a_single_outcome_keeps_the_instruction_beside_the_actor_target_and_code() -> TestResult {
    let scratch = private_tempdir()?;
    let runtime = Runtime::new(scratch.path().join("data"), ());
    for (end, expected_code) in [
        (End::Success, None),
        (End::Refusal("instruction_stale"), Some("instruction_stale")),
        (
            End::Refusal("instruction_mismatch"),
            Some("instruction_mismatch"),
        ),
    ] {
        let finished = exec::<Instructed>(
            &runtime,
            &origin(),
            single(Some(SESSION), Some(MESSAGE), end),
        );
        let (result, warning) = finished.settle();
        assert_eq!(result.err().as_ref().map(Error::code), expected_code);
        assert!(warning.is_none());
    }

    let records = records(runtime.audit_log())?;
    let expected = [
        (Status::Success, "note-updated", None),
        (Status::Failure, "note-1", Some("instruction_stale")),
        (Status::Failure, "note-1", Some("instruction_mismatch")),
    ];
    assert_eq!(records.len(), expected.len());
    for (record, (status, target, code)) in records.iter().zip(expected) {
        assert_eq!(record.status, status);
        assert_eq!(record.target.as_deref(), Some(target));
        assert_eq!(record.self_reported_actor.as_deref(), Some("agent-7"));
        assert_eq!(record.error_code.as_deref(), code);
        assert_eq!(ids(record), (Some(SESSION), Some(MESSAGE)));
    }
    let raw = lines(runtime.audit_log())?;
    assert_eq!(FORMAT, 6);
    assert_eq!(raw.len(), 6);
    for pair in raw.chunks_exact(2) {
        let [start, outcome] = pair else {
            return Err("expected a line pair".into());
        };
        assert_eq!(start["format"], 6);
        assert_eq!(start["phase"], "started");
        assert!(start["instruction_session"].is_null());
        assert!(start["instruction_message"].is_null());
        assert_eq!(outcome["format"], 6);
        assert_eq!(outcome["phase"], "outcome");
        assert_eq!(start["id"], outcome["id"]);
        assert_eq!(outcome["instruction_session"], SESSION);
        assert_eq!(outcome["instruction_message"], MESSAGE);
    }
    Ok(())
}

#[test]
fn missing_notes_and_an_interrupted_command_keep_only_known_ids() -> TestResult {
    let scratch = private_tempdir()?;
    let runtime = Runtime::new(scratch.path().join("data"), ());
    let origin = origin();
    for session in [Some(SESSION), None] {
        let (result, warning) = exec::<Instructed>(
            &runtime,
            &origin,
            single(session, None, End::Refusal("instruction_not_found")),
        )
        .settle();
        assert_eq!(
            result.expect_err("command is refused").code(),
            "instruction_not_found"
        );
        assert!(warning.is_none());
    }
    let interrupted = std::panic::catch_unwind(|| {
        exec::<Instructed>(
            &runtime,
            &origin,
            single(Some(SESSION), Some(MESSAGE), End::Interrupted),
        )
    });
    assert!(interrupted.is_err());
    let [session_only, no_notes, unknown] = records(runtime.audit_log())?
        .try_into()
        .map_err(|_| "expected two settled records and one start")?;
    assert_eq!(session_only.status, Status::Failure);
    assert_eq!(ids(&session_only), (Some(SESSION), None));
    assert_eq!(no_notes.status, Status::Failure);
    assert_eq!(ids(&no_notes), (None, None));
    assert_eq!(unknown.status, Status::Unknown);
    assert_eq!(unknown.target.as_deref(), Some("note-1"));
    assert_eq!(ids(&unknown), (None, None));
    assert_eq!(lines(runtime.audit_log())?.len(), 5);
    Ok(())
}

#[test]
fn read_only_and_detached_contexts_ignore_instruction_notes() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    let runtime = Runtime::new(&root, ());
    let origin = origin();
    let (result, warning) = exec::<Instructed>(&runtime, &origin, Command::ReadOnly).settle();
    result?;
    assert!(warning.is_none());
    Instructed::run(&runtime.ctx(&origin), Command::ReadOnly)?;
    assert!(!root.exists());
    Ok(())
}

#[test]
fn both_lines_of_each_item_carry_its_own_instruction_ids() -> TestResult {
    let scratch = private_tempdir()?;
    let runtime = Runtime::new(scratch.path().join("data"), ());
    let items = vec![
        Item::wrote(Some("note-1".to_owned()))
            .on_instruction(Some(SESSION.to_owned()), Some(MESSAGE.to_owned())),
        Item::refused(Some("note-2".to_owned()), "instruction_stale")
            .on_instruction(Some("session-8".to_owned()), Some("message-43".to_owned())),
        Item::wrote(Some("note-3".to_owned())),
        Item::wrote(Some("note-4".to_owned()))
            .on_instruction(Some("instruction words".to_owned()), None),
    ];
    let finished = exec::<Instructed>(&runtime, &origin(), Command::Items(items));
    assert!(finished.result().is_ok());
    let started = lines(runtime.audit_log())?;
    assert_eq!(started.len(), 4);
    assert!(finished.settle().1.is_none());
    let raw = lines(runtime.audit_log())?;
    assert_eq!(raw.len(), 8);

    let records = records(runtime.audit_log())?;
    let expected = [
        (
            (Some(SESSION), Some(MESSAGE)),
            Status::Success,
            "note-1",
            None,
        ),
        (
            (Some("session-8"), Some("message-43")),
            Status::Failure,
            "note-2",
            Some("instruction_stale"),
        ),
        ((None, None), Status::Success, "note-3", None),
        (
            (Some(TARGET_PLACEHOLDER), None),
            Status::Success,
            "note-4",
            None,
        ),
    ];
    assert_eq!(records.len(), expected.len());
    for ((start, outcome), (record, (instruction, status, target, code))) in started
        .iter()
        .zip(&raw[4..])
        .zip(records.iter().zip(expected))
    {
        assert_eq!(start["phase"], "started");
        assert_eq!(outcome["phase"], "outcome");
        assert_eq!(start["id"], outcome["id"]);
        for line in [start, outcome] {
            assert_eq!(line["target"], target);
            assert_eq!(line["instruction_session"].as_str(), instruction.0);
            assert_eq!(line["instruction_message"].as_str(), instruction.1);
        }
        assert_eq!(ids(record), instruction);
        assert_eq!(record.status, status);
        assert_eq!(record.error_code.as_deref(), code);
    }
    Ok(())
}

#[test]
fn a_format_five_record_upgrades_and_the_writer_guards_direct_appends() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(root);
    cw_fs::append(
        &log.path(),
        br#"{"format":5,"phase":"standalone","at":"2026-01-01T00:00:00Z","command":"note update","status":"success","target":"note-1","self_reported_actor":"agent-7"}
"#,
    )?;
    let [mut older] = records(&log)?
        .try_into()
        .map_err(|_| "expected one old record")?;
    assert_eq!(ids(&older), (None, None));
    assert_eq!(older.target.as_deref(), Some("note-1"));
    assert_eq!(older.self_reported_actor.as_deref(), Some("agent-7"));

    older.instruction_session = Some("keep these instruction words private".to_owned());
    older.instruction_message = Some(" message-42 ".to_owned());
    log.append(&older, Duration::from_secs(1))?;
    let raw = lines(&log)?;
    assert_eq!(raw.len(), 2);
    assert_eq!(raw[0]["format"], 5);
    assert_eq!(raw[1]["format"], 6);
    assert_eq!(raw[1]["instruction_session"], TARGET_PLACEHOLDER);
    assert_eq!(raw[1]["instruction_message"], TARGET_PLACEHOLDER);
    Ok(())
}

#[test]
fn instruction_notes_use_the_target_identifier_rule_without_trimming() -> TestResult {
    let scratch = private_tempdir()?;
    let runtime = Runtime::new(scratch.path().join("data"), ());
    let max = "A9.-_@+:/"
        .chars()
        .cycle()
        .take(TARGET_MAX_LEN)
        .collect::<String>();
    let over = format!("{max}a");
    let cases = [
        "",
        "instruction words",
        " session-7 ",
        "message-42\n",
        "naïve",
        &over,
        &max,
    ];
    for value in cases {
        let (result, warning) = exec::<Instructed>(
            &runtime,
            &origin(),
            single(Some(value), Some(value), End::Success),
        )
        .settle();
        result?;
        assert!(warning.is_none());
    }
    let records = records(runtime.audit_log())?;
    assert_eq!(records.len(), cases.len());
    for (record, value) in records.iter().zip(cases) {
        let expected = if value == max {
            &max
        } else {
            TARGET_PLACEHOLDER
        };
        assert_eq!(ids(record), (Some(expected), Some(expected)), "{value:?}");
    }
    let text = String::from_utf8(cw_fs::read(&runtime.audit_log().path(), CAP)?)?;
    assert!(!text.contains("instruction words"));
    assert!(!text.contains(&over));
    Ok(())
}

// STD-05 §R13–R14 inventory: single-command outcome and both itemized phases.
#[test]
fn credential_shapes_are_guarded_on_command_and_item_writes() -> TestResult {
    struct Targeted;
    impl App for Targeted {
        type State = ();
        type Command = String;
        type Outcome = String;
        type Error = Error;

        fn audit(_: &String) -> Option<AuditMeta> {
            Some(AuditMeta::new("note target"))
        }
        fn subject(_: &Ctx<'_, ()>, command: &String) -> Option<String> {
            Some(command.clone())
        }
        fn run(_: &Ctx<'_, ()>, command: String) -> Result<String, Error> {
            Ok(command)
        }
        fn target(outcome: &String) -> Option<String> {
            Some(outcome.clone())
        }
    }
    let scratch = private_tempdir()?;
    let runtime = Runtime::new(scratch.path().join("data"), ());
    let value = format!("sk-proj-{}", "x".repeat(20));
    let origin = Origin::new(Surface::MCP, Some(value.clone()));
    let (result, warning) = exec::<Instructed>(
        &runtime,
        &origin,
        single(Some(&value), Some(&value), End::Success),
    )
    .settle();
    result?;
    assert!(warning.is_none());
    let item =
        Item::wrote(Some(value.clone())).on_instruction(Some(value.clone()), Some(value.clone()));
    let (result, warning) =
        exec::<Instructed>(&runtime, &origin, Command::Items(vec![item])).settle();
    result?;
    assert!(warning.is_none());
    let raw = cw_fs::read(&runtime.audit_log().path(), CAP)?;
    assert!(
        !raw.windows(value.len())
            .any(|window| window == value.as_bytes())
    );
    let written = lines(runtime.audit_log())?;
    assert_eq!(written.len(), 4);
    for line in &written {
        assert_eq!(line["self_reported_actor"], "<invalid>");
    }
    for line in [&written[1], &written[2], &written[3]] {
        assert_eq!(line["instruction_session"], "<invalid>");
        assert_eq!(line["instruction_message"], "<invalid>");
    }
    for line in [&written[2], &written[3]] {
        assert_eq!(line["target"], "<invalid>");
    }
    let read = records(runtime.audit_log())?;
    assert_eq!(read.len(), 2);
    for record in &read {
        assert_eq!(record.self_reported_actor.as_deref(), Some("<invalid>"));
        assert_eq!(ids(record), (Some("<invalid>"), Some("<invalid>")));
    }
    assert_eq!(read[1].target.as_deref(), Some("<invalid>"));
    let (result, warning) = exec::<Targeted>(&runtime, &origin, value.clone()).settle();
    result?;
    assert!(warning.is_none());
    let all = lines(runtime.audit_log())?;
    for line in &all[4..] {
        assert_eq!(line["target"], "<invalid>");
    }
    let raw = cw_fs::read(&runtime.audit_log().path(), CAP)?;
    assert!(
        !raw.windows(value.len())
            .any(|window| window == value.as_bytes())
    );
    assert_eq!(
        records(runtime.audit_log())?[2].target.as_deref(),
        Some("<invalid>")
    );
    Ok(())
}
