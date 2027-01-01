//! A failure on stderr, and the exit code its kind calls for.

use cw_app::Env;
use cw_base::{Error, Kind};
use cw_cli::{Format, Probe, Sink, Terminal, exit_code};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, thiserror::Error)]
#[error("no note named {0}")]
struct Missing(&'static str);

#[derive(Debug, thiserror::Error)]
#[error("bad \u{7f} \u{80} \u{85} \u{9f} text")]
struct Controls;

#[derive(Debug, thiserror::Error)]
#[error("line\u{2028}break and \u{202e}bidi text")]
struct Separators;

struct FailingSerialize;

impl serde::Serialize for FailingSerialize {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("cannot encode"))
    }
}

#[derive(Debug, thiserror::Error)]
#[error("inner cause")]
struct InnerCause;

#[derive(Debug, thiserror::Error)]
#[error("middle cause")]
struct MiddleCause(#[source] InnerCause);

#[derive(Debug, thiserror::Error)]
#[error("outer failure")]
struct OuterFailure(#[source] MiddleCause);

fn report(
    format: Option<Format>,
    hint: Option<&str>,
) -> Result<(u8, String, Vec<u8>), Box<dyn std::error::Error>> {
    let terminal = Terminal::decide(&Env::default(), "notes", Probe::piped(), format);
    let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
    let error = Error::new(Kind::NotFound, "note_not_found", Missing("draft"));
    let exit = sink.report(&error, hint);
    let (out, err) = sink.into_parts();
    Ok((exit.code(), String::from_utf8(err)?, out))
}

#[test]
fn text_mode_prints_error_first_on_stderr() -> TestResult {
    let (code, err, out) = report(None, Some("run `notes list` to see the names"))?;
    assert_eq!(
        err,
        "error: no note named draft\nhint: run `notes list` to see the names\n"
    );
    assert!(out.is_empty());
    assert_eq!(code, 1);
    Ok(())
}

#[test]
fn json_mode_prints_one_object_with_error_code_and_hint() -> TestResult {
    let (_, err, out) = report(Some(Format::Json), Some("run `notes list`"))?;
    assert!(out.is_empty());
    assert_eq!(err.lines().count(), 1);
    let value: serde_json::Value = serde_json::from_str(&err)?;
    assert_eq!(
        value,
        serde_json::json!({
            "error": "no note named draft",
            "code": "note_not_found",
            "hint": "run `notes list`",
        })
    );

    let (_, err, _) = report(Some(Format::Json), None)?;
    let value: serde_json::Value = serde_json::from_str(&err)?;
    assert_eq!(
        value,
        serde_json::json!({"error": "no note named draft", "code": "note_not_found", "hint": null})
    );
    Ok(())
}

#[test]
fn json_mode_escapes_del_and_c1_controls_and_parses_back() -> TestResult {
    let hint = "try \u{7f}\u{85}\u{9f}\u{80}\tagain\u{1b}";
    let error = Error::new(Kind::Refused, "bad_text", Controls);
    let terminal = Terminal::decide(&Env::default(), "notes", Probe::piped(), Some(Format::Json));
    let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
    sink.report(&error, Some(hint));
    let err = String::from_utf8(sink.into_parts().1)?;

    assert_eq!(
        err,
        concat!(
            "{\"error\":\"bad \\u007f \\u0080 \\u0085 \\u009f text\",\"code\":\"bad_text\",",
            "\"hint\":\"try \\u007f\\u0085\\u009f\\u0080\\tagain\\u001b\"}\n"
        )
    );
    let value: serde_json::Value = serde_json::from_str(&err)?;
    assert_eq!(value["error"], "bad \u{7f} \u{80} \u{85} \u{9f} text");
    assert_eq!(value["hint"], hint);
    Ok(())
}

#[test]
fn json_mode_escapes_separators_and_bidi_as_json_unicode_and_parses_back() -> TestResult {
    let hint = "two\u{2029}lines and \u{2066}isolate\u{2069}";
    let error = Error::new(Kind::Refused, "bad_text", Separators);
    let terminal = Terminal::decide(&Env::default(), "notes", Probe::piped(), Some(Format::Json));
    let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
    sink.report(&error, Some(hint));
    let err = String::from_utf8(sink.into_parts().1)?;

    assert_eq!(
        err,
        concat!(
            "{\"error\":\"line\\u2028break and \\u202ebidi text\",\"code\":\"bad_text\",",
            "\"hint\":\"two\\u2029lines and \\u2066isolate\\u2069\"}\n"
        )
    );
    let value: serde_json::Value = serde_json::from_str(&err)?;
    assert_eq!(value["error"], "line\u{2028}break and \u{202e}bidi text");
    assert_eq!(value["hint"], hint);
    Ok(())
}

#[test]
fn text_mode_escapes_separators_with_braces_in_report_notice_and_warn() -> TestResult {
    let terminal = Terminal::decide(&Env::default(), "notes", Probe::piped(), None);
    let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
    sink.report(
        &Error::new(Kind::Refused, "bad_text", Separators),
        Some("two\u{2029}lines"),
    );
    sink.notice("a\u{2028}b");
    sink.warn("c\u{202e}d");
    let err = String::from_utf8(sink.into_parts().1)?;

    assert_eq!(
        err,
        concat!(
            "error: line\\u{2028}break and \\u{202e}bidi text\n",
            "hint: two\\u{2029}lines\n",
            "a\\u{2028}b\n",
            "warning: c\\u{202e}d\n",
        )
    );
    Ok(())
}

#[test]
fn crate_error_kinds_match_documented_classification() -> TestResult {
    let io_error = cw_cli::Error::Output(std::io::Error::other("disk full"));
    assert_eq!(io_error.kind(), Kind::Io);

    let json_error = serde_json::to_string(&FailingSerialize)
        .err()
        .ok_or("expected serialization failure")?;
    let error = cw_cli::Error::Encode(json_error);
    assert_eq!(error.kind(), Kind::Internal);
    Ok(())
}

#[test]
fn report_renders_source_cause_chain_in_text_and_json() -> TestResult {
    let error = Error::new(
        Kind::Io,
        "chain_failed",
        OuterFailure(MiddleCause(InnerCause)),
    );

    let text_terminal = Terminal::decide(&Env::default(), "notes", Probe::piped(), None);
    let mut text_sink = Sink::new(text_terminal, Vec::new(), Vec::new());
    text_sink.report(&error, None);
    assert_eq!(
        String::from_utf8(text_sink.into_parts().1)?,
        "error: outer failure: middle cause: inner cause\n"
    );

    let json_terminal =
        Terminal::decide(&Env::default(), "notes", Probe::piped(), Some(Format::Json));
    let mut json_sink = Sink::new(json_terminal, Vec::new(), Vec::new());
    json_sink.report(&error, None);
    let value: serde_json::Value =
        serde_json::from_str(&String::from_utf8(json_sink.into_parts().1)?)?;
    assert_eq!(value["error"], "outer failure: middle cause: inner cause");
    Ok(())
}

#[test]
fn usage_exits_2_and_every_other_kind_exits_1() {
    for kind in [
        Kind::Usage,
        Kind::NotFound,
        Kind::Refused,
        Kind::Busy,
        Kind::Corrupt,
        Kind::Incompatible,
        Kind::Config,
        Kind::Io,
        Kind::Internal,
    ] {
        // Exhaustive: a new kind fails to compile here until it is listed.
        let expected = match kind {
            Kind::Usage => 2,
            Kind::NotFound
            | Kind::Refused
            | Kind::Busy
            | Kind::Corrupt
            | Kind::Incompatible
            | Kind::Config
            | Kind::Io
            | Kind::Internal => 1,
        };
        assert_eq!(exit_code(kind), expected, "{kind:?}");
        for format in [Format::Table, Format::Json] {
            let probe = Probe::piped();
            let terminal = Terminal::decide(&Env::default(), "notes", probe, Some(format));
            let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
            let exit = sink.report(&Error::new(kind, "code", Missing("draft")), None);
            assert_eq!(exit.code(), expected, "{kind:?} reported as {format:?}");
        }
    }
}
