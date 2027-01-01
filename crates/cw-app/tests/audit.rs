//! Reading the audit log: older formats through their upgrade steps, a
//! newer format refused.

use cw_app::{AuditLog, Cap, Error, Status};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[test]
fn older_lines_are_upgraded_and_a_newer_line_is_refused() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(&root);
    let lines = [
        r#"{"format":1,"at":"2026-01-01T00:00:00Z","command":"note add","status":"success","target":"n-1","error_code":null,"duration_ms":3}"#,
        r#"{"format":2,"at":"2026-01-02T00:00:00Z","actor":"u","command":"note remove","status":"failure","target":null,"error_code":"note_missing","duration_ms":1}"#,
        r#"{"format":3,"at":"2026-01-03T00:00:00Z","surface":"cli","actor":"u","command":"note add","status":"success","target":"n-2","error_code":null,"duration_ms":0}"#,
        r#"{"format":99,"at":"2026-01-04T00:00:00Z","command":"note add"}"#,
    ];
    cw_fs::append(&log.path(), format!("{}\n", lines.join("\n")).as_bytes())?;

    let mut read = log.read(Cap::bytes(1 << 16))?.into_iter();
    assert_eq!(read.len(), 4);

    let v1 = read.next().ok_or("line 1")??;
    assert_eq!(v1.command, "note add");
    assert_eq!(v1.target.as_deref(), Some("n-1"));
    assert_eq!(v1.self_reported_actor, None);
    assert_eq!(v1.euid, None);
    assert_eq!(v1.surface, None);
    assert_eq!(v1.duration_ms, Some(3));

    let v2 = read.next().ok_or("line 2")??;
    assert_eq!(v2.status, Status::Failure);
    assert_eq!(v2.self_reported_actor.as_deref(), Some("u"));
    assert_eq!(v2.euid, None);
    assert_eq!(v2.surface, None);
    assert_eq!(v2.error_code.as_deref(), Some("note_missing"));

    let v3 = read.next().ok_or("line 3")??;
    assert_eq!(v3.status, Status::Success);
    assert_eq!(v3.surface.as_deref(), Some("cli"));
    assert_eq!(v3.target.as_deref(), Some("n-2"));
    assert_eq!(v3.duration_ms, Some(0));

    assert!(matches!(
        read.next(),
        Some(Err(Error::NewerFormat {
            line: 4,
            found: 99,
            supported: cw_app::audit::FORMAT,
            ..
        }))
    ));
    Ok(())
}

#[test]
fn a_started_line_keeps_its_target_and_the_outcome_line_replaces_the_record() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(&root);
    let lines = [
        r#"{"format":4,"phase":"started","id":"a","at":"2026-01-01T00:00:00Z","surface":"mcp","actor":"u","command":"note touch","status":"unknown","target":"n-1","error_code":null,"duration_ms":null}"#,
        r#"{"format":4,"phase":"started","id":"b","at":"2026-01-02T00:00:00Z","surface":"mcp","actor":"u","command":"note touch","status":"unknown","target":"n-2","error_code":null,"duration_ms":null}"#,
        r#"{"format":4,"phase":"outcome","id":"b","at":"2026-01-02T00:00:00Z","surface":"mcp","actor":"u","command":"note touch","status":"failure","target":"n-2","error_code":"write_refused","duration_ms":2}"#,
        r#"{"format":4,"phase":"started","id":"c","at":"2026-01-03T00:00:00Z","surface":"mcp","actor":"u","command":"note touch","status":"unknown","target":null,"error_code":null,"duration_ms":null}"#,
    ];
    cw_fs::append(&log.path(), format!("{}\n", lines.join("\n")).as_bytes())?;

    let mut read = log.read(Cap::bytes(1 << 16))?.into_iter();
    let unknown = read.next().ok_or("start a")??;
    assert_eq!(unknown.status, Status::Unknown);
    assert_eq!(unknown.target.as_deref(), Some("n-1"));
    assert_eq!(unknown.error_code, None);
    assert_eq!(unknown.duration_ms, None);

    let failed = read.next().ok_or("pair b")??;
    assert_eq!(failed.status, Status::Failure);
    assert_eq!(failed.target.as_deref(), Some("n-2"));
    assert_eq!(failed.error_code.as_deref(), Some("write_refused"));

    let unnamed = read.next().ok_or("start c")??;
    assert_eq!(unnamed.status, Status::Unknown);
    assert_eq!(unnamed.target, None);
    Ok(())
}

#[test]
fn an_outcome_keeps_its_starts_target_and_an_unlike_outcome_is_corrupt() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(&root);
    let line = |phase: &str, id: &str, command: &str, status: &str, target: Option<&str>| {
        serde_json::json!({
            "format": 6, "phase": phase, "id": id, "at": "2026-01-01T00:00:00Z",
            "surface": "cli", "self_reported_actor": null, "euid": null,
            "command": command, "status": status, "target": target,
            "instruction_session": null, "instruction_message": null,
            "error_code": null, "duration_ms": 1,
        })
        .to_string()
    };
    let lines = [
        line("started", "a", "note touch", "unknown", Some("n-1")),
        line("outcome", "a", "note touch", "success", None),
        line("started", "b", "note touch", "unknown", Some("n-2")),
        line("outcome", "b", "note remove", "success", None),
        line("started", "c", "note touch", "unknown", Some("n-3")),
        line("outcome", "c", "note touch", "unknown", None),
    ];
    cw_fs::append(&log.path(), format!("{}\n", lines.join("\n")).as_bytes())?;

    let read = log.read(Cap::bytes(1 << 16))?;
    let [
        Ok(kept),
        Ok(unlike),
        Err(other_command),
        Ok(unfinished),
        Err(no_result),
    ] = read.as_slice()
    else {
        return Err(format!("three records and two line errors expected, got {read:?}").into());
    };
    assert_eq!(kept.status, Status::Success);
    assert_eq!(kept.target.as_deref(), Some("n-1"));
    for (start, target) in [(unlike, "n-2"), (unfinished, "n-3")] {
        assert_eq!(start.status, Status::Unknown);
        assert_eq!(start.target.as_deref(), Some(target));
    }
    assert!(matches!(other_command, Error::Corrupt { line: 4, .. }));
    assert!(matches!(no_result, Error::Corrupt { line: 6, .. }));
    Ok(())
}

#[test]
fn a_line_before_format_5_names_no_euid_and_only_its_actor() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(&root);
    let line = serde_json::json!({
        "format": 4, "phase": "standalone", "at": "2026-01-01T00:00:00Z", "surface": "cli",
        "actor": "u", "self_reported_actor": "other", "euid": 0, "command": "note add",
        "status": "success", "target": null, "error_code": null, "duration_ms": 1,
    });
    cw_fs::append(&log.path(), format!("{line}\n").as_bytes())?;

    let read = log.read(Cap::bytes(1 << 16))?;
    let [Ok(record)] = read.as_slice() else {
        return Err(format!("one readable line expected, got {read:?}").into());
    };
    assert_eq!(record.self_reported_actor.as_deref(), Some("u"));
    assert_eq!(record.euid, None);
    Ok(())
}

#[test]
fn a_line_too_long_for_the_tail_is_refused_and_appends_go_on() -> TestResult {
    const LIMIT: usize = 64 * 1024;
    let (_scratch, log, mut record) = seeded_log()?;
    let wait = std::time::Duration::from_secs(5);
    let length = || cw_fs::read(&log.path(), Cap::bytes(1 << 20)).map(|bytes| bytes.len());

    record.command = String::new();
    let before = length()?;
    log.append(&record, wait)?;
    let empty = length()? - before;

    record.command = "x".repeat(LIMIT - empty + 1);
    let before = length()?;
    assert!(matches!(log.append(&record, wait), Err(Error::Encode(_))));
    assert_eq!(length()?, before);

    record.command = "x".repeat(LIMIT - empty);
    log.append(&record, wait)?;
    assert_eq!(length()? - before, LIMIT);
    record.command = "note add".to_owned();
    log.append(&record, wait)?;
    let read = log.read(Cap::bytes(1 << 20))?;
    assert_eq!(read.len(), 4);
    assert!(read.iter().all(Result::is_ok));
    Ok(())
}

#[test]
fn a_line_torn_near_the_limit_does_not_stop_later_appends() -> TestResult {
    const LIMIT: usize = 64 * 1024;
    let (_scratch, log, mut record) = seeded_log()?;
    let wait = std::time::Duration::from_secs(5);
    let cap = Cap::bytes(1 << 20);
    let seed = cw_fs::read(&log.path(), cap)?;

    record.command = String::new();
    log.append(&record, wait)?;
    let empty = cw_fs::read(&log.path(), cap)?.len() - seed.len();
    cw_fs::write_atomic(&log.path(), &seed)?;

    // A whole line of the maximum length, then another one to tear.
    let mut long = record.clone();
    long.command = "x".repeat(LIMIT - empty);
    log.append(&long, wait)?;
    log.append(&long, wait)?;
    let bytes = cw_fs::read(&log.path(), cap)?;
    assert_eq!(bytes.len(), seed.len() + 2 * LIMIT);

    record.command = "note add".to_owned();
    let before_torn = bytes.len() - LIMIT;
    for kept in [1, LIMIT / 2, LIMIT - 1000, LIMIT - 3, LIMIT - 2, LIMIT - 1] {
        cw_fs::write_atomic(&log.path(), &bytes[..before_torn + kept])?;
        log.append(&record, wait)
            .map_err(|error| format!("{kept} bytes of the torn line kept: {error}"))?;
        let mut read = log.read(cap)?;
        // The seed, the whole long line, the closed torn line and the record.
        assert_eq!(read.len(), 4, "{kept}");
        let last = read.pop().ok_or("no last line")??;
        assert_eq!(last.command, record.command, "{kept}");
        assert_eq!(last.at, record.at, "{kept}");
        assert_eq!(last.target, record.target, "{kept}");
    }
    Ok(())
}

#[test]
fn a_long_torn_line_hides_neither_a_newer_format_nor_an_unknown_one() -> TestResult {
    const LIMIT: usize = 64 * 1024;
    let (_scratch, log, record) = seeded_log()?;
    let wait = std::time::Duration::from_secs(5);
    let cap = Cap::bytes(1 << 20);
    let seed = cw_fs::read(&log.path(), cap)?;

    // A newer line of the maximum length, then the longest torn line that is
    // not whole JSON, in a log longer than the tail an append reads.
    let head = r#"{"format":99,"command":""#;
    let newer = format!("{head}{}\"}}\n", "x".repeat(LIMIT - head.len() - 3));
    assert_eq!(newer.len(), LIMIT);
    let mut content = seed.repeat(LIMIT / seed.len() + 1);
    content.extend_from_slice(newer.as_bytes());
    content.extend_from_slice(&newer.as_bytes()[..LIMIT - 2]);
    cw_fs::write_atomic(&log.path(), &content)?;
    let refused = log.append(&record, wait);
    assert!(
        matches!(refused, Err(Error::NewerLog { found: 99, .. })),
        "{refused:?}"
    );
    assert_eq!(cw_fs::read(&log.path(), cap)?, content);

    // More unreadable bytes than the tail holds: the newest format is unknown.
    let mut content = seed;
    content.extend_from_slice("x".repeat(2 * LIMIT).as_bytes());
    cw_fs::write_atomic(&log.path(), &content)?;
    let refused = log.append(&record, wait);
    assert!(
        matches!(refused, Err(Error::UnknownLog { tail: 131_072, .. })),
        "{refused:?}"
    );
    assert_eq!(cw_fs::read(&log.path(), cap)?, content);
    Ok(())
}

/// The effective user ID of a file, read from the file system rather than
/// from the process: the cross-check on the host's `euid`.
#[cfg(unix)]
fn owner_of(path: &std::path::Path) -> Result<u32, Box<dyn std::error::Error>> {
    Ok(rustix::fs::stat(path)?.st_uid)
}

/// A log holding one format 5 line, read back as the record a caller appends.
fn seeded_log() -> Result<(tempfile::TempDir, AuditLog, cw_app::Record), Box<dyn std::error::Error>>
{
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(&root);
    let seed = concat!(
        r#"{"format":5,"phase":"standalone","at":"2026-01-01T00:00:00Z","surface":"mcp","#,
        r#""self_reported_actor":"agent-7","euid":null,"command":"note add","status":"success","#,
        r#""target":"n-1","error_code":null,"duration_ms":1}"#,
    );
    cw_fs::append(&log.path(), format!("{seed}\n").as_bytes())?;
    let read = log.read(Cap::bytes(1 << 16))?;
    let [Ok(record)] = read.as_slice() else {
        return Err(format!("one readable line expected, got {read:?}").into());
    };
    Ok((scratch, log, record.clone()))
}

/// The last line the log holds, as JSON, read whole.
fn last_line(log: &AuditLog) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let bytes = cw_fs::read(&log.path(), Cap::bytes(1 << 16))?;
    let text = String::from_utf8(bytes)?;
    let line = text.lines().last().ok_or("the log has no line")?;
    Ok(serde_json::from_str(line)?)
}

#[test]
fn each_line_carries_the_host_euid_beside_the_self_reported_actor() -> TestResult {
    let (_scratch, log, seeded) = seeded_log()?;
    // The caller passes a forged euid; the host's value is written instead.
    let mut forged = seeded.clone();
    forged.euid = Some(4_000_000_000);
    log.append(&forged, std::time::Duration::from_secs(1))?;

    let line = last_line(&log)?;
    assert_eq!(line["format"], cw_app::audit::FORMAT);
    assert_eq!(line["self_reported_actor"], "agent-7");
    assert!(
        line.get("actor").is_none(),
        "the claim is named, not `actor`"
    );
    #[cfg(unix)]
    assert_eq!(line["euid"], serde_json::json!(owner_of(&log.path())?));
    #[cfg(not(unix))]
    assert!(line["euid"].is_null(), "no host identity on this platform");

    let read = log.read(Cap::bytes(1 << 16))?;
    let [_, Ok(stamped)] = read.as_slice() else {
        return Err(format!("two readable lines expected, got {read:?}").into());
    };
    assert_eq!(stamped.self_reported_actor.as_deref(), Some("agent-7"));
    #[cfg(unix)]
    assert_eq!(stamped.euid, Some(owner_of(&log.path())?));
    #[cfg(not(unix))]
    assert_eq!(stamped.euid, None);
    Ok(())
}

#[test]
fn a_format_4_line_names_its_claim_and_records_no_euid() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(&root);
    let older = concat!(
        r#"{"format":4,"phase":"standalone","at":"2026-01-01T00:00:00Z","surface":"mcp","#,
        r#""actor":"agent-7","command":"note add","status":"success","target":"n-1","#,
        r#""error_code":null,"duration_ms":2}"#,
    );
    cw_fs::append(&log.path(), format!("{older}\n").as_bytes())?;

    let read = log.read(Cap::bytes(1 << 16))?;
    let [Ok(record)] = read.as_slice() else {
        return Err(format!("one readable line expected, got {read:?}").into());
    };
    assert_eq!(record.self_reported_actor.as_deref(), Some("agent-7"));
    assert_eq!(record.euid, None);
    assert_eq!(record.surface.as_deref(), Some("mcp"));
    Ok(())
}

// STD-05 §R13–R14 inventory: direct AuditLog::append, all four guarded fields.
#[test]
fn credential_shapes_are_guarded_on_direct_appends() -> TestResult {
    let (_scratch, log, seed) = seeded_log()?;
    let prefixes = [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "sk_live_",
        "rk_live_",
        "sk-proj-",
        "sk-",
    ];
    for prefix in prefixes {
        for length in [19, 20] {
            let value = format!("{prefix}{}", "a".repeat(length));
            let mut record = seed.clone();
            record.self_reported_actor = Some(value.clone());
            record.target = Some(value.clone());
            record.instruction_session = Some(value.clone());
            record.instruction_message = Some(value.clone());
            log.append(&record, std::time::Duration::from_secs(1))?;
            let line = last_line(&log)?;
            let expected = if length == 20 { "<invalid>" } else { &value };
            for field in [
                "self_reported_actor",
                "target",
                "instruction_session",
                "instruction_message",
            ] {
                assert_eq!(line[field], expected, "{prefix} {length} {field}");
            }
            let raw = serde_json::to_vec(&line)?;
            if length == 20 {
                assert!(
                    !raw.windows(value.len())
                        .any(|window| window == value.as_bytes())
                );
            }
            let records = log.read(Cap::bytes(1 << 16))?;
            let parsed = records
                .last()
                .ok_or("missing record")?
                .as_ref()
                .map_err(|_| "invalid record")?;
            for actual in [
                &parsed.self_reported_actor,
                &parsed.target,
                &parsed.instruction_session,
                &parsed.instruction_message,
            ] {
                assert_eq!(actual.as_deref(), Some(expected));
            }
        }
    }
    // Longest prefix wins: the short sk- prefix cannot consume sk-proj-'s suffix.
    for value in [
        format!("sk-proj-{}", "x".repeat(19)),
        format!("embedded-ghp_{}", "x".repeat(20)),
        format!("Ghp_{}", "x".repeat(20)),
        "ordinary-hyphenated-id".to_owned(),
        format!("ghp_{}.more", "x".repeat(20)),
    ] {
        let mut record = seed.clone();
        record.target = Some(value.clone());
        log.append(&record, std::time::Duration::from_secs(1))?;
        assert_eq!(last_line(&log)?["target"], value);
    }
    Ok(())
}

#[test]
fn historical_credential_shaped_identifiers_remain_readable() -> TestResult {
    let scratch = private_tempdir()?;
    let root = scratch.path().join("data");
    cw_fs::create_private_dir(&root)?;
    let log = AuditLog::new(root);
    let value = format!("ghp_{}", "x".repeat(20));
    let line = format!(
        "{{\"format\":4,\"phase\":\"standalone\",\"at\":\"2026-01-01T00:00:00Z\",\"actor\":\"{value}\",\"command\":\"note add\",\"status\":\"success\",\"target\":\"{value}\"}}\n"
    );
    cw_fs::append(&log.path(), line.as_bytes())?;
    let read = log.read(Cap::bytes(1 << 16))?;
    let [Ok(record)] = read.as_slice() else {
        return Err("expected historical record".into());
    };
    assert_eq!(record.target.as_deref(), Some(value.as_str()));
    assert_eq!(record.self_reported_actor.as_deref(), Some(value.as_str()));
    assert_eq!(
        cw_fs::read(&log.path(), Cap::bytes(1 << 16))?,
        line.as_bytes()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn both_operations_refuse_a_link_or_shared_root() -> TestResult {
    use std::os::unix::fs::symlink;
    let (scratch, log, record) = seeded_log()?;
    let link = scratch.path().join("alias");
    symlink(log.root(), &link)?;
    let cap = Cap::bytes(65536);
    let before = cw_fs::read(&log.path(), cap)?;
    let alias = AuditLog::new(link);
    assert!(matches!(
        alias.read(cap),
        Err(Error::Fs(cw_fs::Error::Symlink { .. }))
    ));
    assert!(alias.append(&record, std::time::Duration::ZERO).is_err());
    set_fixture_mode(log.root(), 0o755)?;
    assert!(matches!(
        log.read(cap),
        Err(Error::Fs(cw_fs::Error::Permissions { .. }))
    ));
    assert!(log.append(&record, std::time::Duration::ZERO).is_err());
    assert!(!log.lock_path().exists());
    assert_eq!(cw_fs::read(&log.path(), cap)?, before);
    Ok(())
}

#[cfg(unix)]
#[test]
fn both_operations_refuse_a_replaceable_ancestor() -> TestResult {
    let (scratch, _, record) = seeded_log()?;
    let parent = scratch.path().join("shared");
    let log = AuditLog::new(parent.join("private"));
    cw_fs::create_private_dir(log.root())?;
    set_fixture_mode(&parent, 0o777)?;
    assert!(log.read(Cap::bytes(65536)).is_err());
    assert!(log.append(&record, std::time::Duration::ZERO).is_err());
    assert!(!log.lock_path().exists());
    Ok(())
}

#[test]
fn reads_leave_missing_parents_absent_and_appends_create_private_roots() -> TestResult {
    let (scratch, _, record) = seeded_log()?;
    let parent = scratch.path().join("missing");
    let log = AuditLog::new(parent.join("data"));
    assert!(log.read(Cap::bytes(65536))?.is_empty());
    assert!(!parent.exists());
    log.append(&record, std::time::Duration::from_secs(1))?;
    assert!(cw_fs::inspect_dir(&parent)?);
    assert!(cw_fs::inspect_dir(log.root())?);
    assert_eq!(log.read(Cap::bytes(65536))?.len(), 1);
    Ok(())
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

#[cfg(unix)]
#[expect(
    clippy::disallowed_methods,
    reason = "only the test fixture creates unsafe modes"
)]
fn set_fixture_mode(path: &std::path::Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}
