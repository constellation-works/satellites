//! Every character a frame must not hold raw is escaped on the wire: the SDK
//! writes DEL, the C1 controls, the line and paragraph separators and the
//! bidirectional formatting characters raw, and the server writes them as
//! `\uXXXX` instead. The frames still parse and the values read back as they
//! were.

use cw_app::Runtime;
use cw_base::{Error, Kind};
use cw_mcp::testing::Harness;
use cw_mcp::{Access, Server, ServerInfo, Tool, ToolCall, ToolFailure, ToolReply};
use serde_json::{Value, json};

/// DEL and the C1 controls around ordinary text, a character just outside
/// each end of the range, one beyond ASCII and a control `serde_json`
/// already escapes.
const CONTROLS: &str = "a\u{7f}b\u{80}c\u{85}d\u{9f}e\u{7e}\u{a0}é\u{1b}";

/// Each of the fourteen separators and bidirectional formatting characters,
/// between ordinary text, then a zero-width joiner and non-ASCII text, which
/// stay as they are.
const SEPARATORS: &str = "a\u{2028}b\u{2029}c\u{61c}d\u{200e}e\u{200f}f\u{202a}\
                          g\u{202b}h\u{202c}i\u{202d}j\u{202e}k\u{2066}l\u{2067}m\u{2068}\
                          n\u{2069}o\u{200d}é漢";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Input {
    /// The text to say back, or to fail with.
    text: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Said(String);

fn echo(_: &Runtime<()>, _: &ToolCall, input: Input) -> Result<ToolReply, ToolFailure> {
    Ok(json!({ "text": input.text }).into())
}

fn reject(_: &Runtime<()>, _: &ToolCall, input: Input) -> Result<ToolReply, ToolFailure> {
    Err(Error::new(Kind::Refused, "rejected", Said(input.text)).into())
}

fn started(root: &std::path::Path) -> TestResult<Harness> {
    let tools = vec![
        Tool::new::<Input>("echo", "Say the text back.", Access::ReadOnly, echo),
        Tool::new::<Input>("reject", "Fail with the text.", Access::Mutating, reject),
    ];
    let info = ServerInfo::new("escape", "1.0.0", "escape_panicked");
    let server = Server::new(info, Runtime::new(root, ()), tools)?;
    let mut harness = Harness::start(server)?;
    harness.initialize("escape-client")?;
    Ok(harness)
}

/// Call `tool` with `text` and return the reply's line as written and parsed.
fn call(harness: &mut Harness, tool: &str, text: &str) -> TestResult<(String, Value)> {
    let request = json!({
        "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": tool, "arguments": { "text": text } },
    });
    harness.send(&request.to_string())?;
    let line = harness.receive_line()?;
    let value = serde_json::from_str(&line)?;
    Ok((line, value))
}

/// Whether a frame must not hold `character` raw: DEL, the C1 controls, the
/// line and paragraph separators and the bidirectional formatting characters.
fn must_escape(character: char) -> bool {
    matches!(
        character,
        '\u{7f}'..='\u{9f}'
            | '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// Nothing in `line` is left raw but the ASCII a JSON encoder keeps.
fn assert_escaped(line: &str) {
    assert!(!line.chars().any(must_escape), "{line:?}");
    for escape in ["\\u007f", "\\u0080", "\\u0085", "\\u009f"] {
        assert!(line.contains(escape), "{escape} in {line:?}");
    }
    // serde_json's own escape for ESC, a neighbour on each side, and é.
    assert!(line.contains("\\u001b"), "{line:?}");
    assert!(line.contains("\u{7e}\u{a0}é"), "{line:?}");
}

/// Each separator and bidirectional mark in `line` is an escape, and the
/// text around them, including the zero-width joiner, is as it was.
fn assert_separators_escaped(line: &str) {
    assert!(!line.chars().any(must_escape), "{line:?}");
    let escapes = [
        "\\u2028", "\\u2029", "\\u061c", "\\u200e", "\\u200f", "\\u202a", "\\u202b", "\\u202c",
        "\\u202d", "\\u202e", "\\u2066", "\\u2067", "\\u2068", "\\u2069",
    ];
    for escape in escapes {
        assert!(line.contains(escape), "{escape} in {line:?}");
    }
    assert!(line.contains("o\u{200d}é漢"), "{line:?}");
}

#[test]
fn a_tool_result_reaches_the_client_with_the_controls_escaped() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut harness = started(root.path())?;
    let (line, reply) = call(&mut harness, "echo", CONTROLS)?;
    assert_escaped(&line);
    assert_eq!(
        reply["result"]["structuredContent"],
        json!({ "text": CONTROLS }),
        "{line}"
    );
    harness.close()??;
    Ok(())
}

#[test]
fn an_error_message_reaches_the_client_with_the_controls_escaped() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut harness = started(root.path())?;
    let (line, reply) = call(&mut harness, "reject", CONTROLS)?;
    assert_escaped(&line);
    assert_eq!(reply["result"]["isError"], true, "{line}");
    assert_eq!(
        reply["result"]["structuredContent"]["message"], CONTROLS,
        "{line}"
    );
    harness.close()??;
    Ok(())
}

#[test]
fn a_tool_result_reaches_the_client_with_the_separators_and_bidi_marks_escaped() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut harness = started(root.path())?;
    let (line, reply) = call(&mut harness, "echo", SEPARATORS)?;
    assert_separators_escaped(&line);
    assert_eq!(
        reply["result"]["structuredContent"],
        json!({ "text": SEPARATORS }),
        "{line}"
    );
    harness.close()??;
    Ok(())
}

#[test]
fn an_error_message_reaches_the_client_with_the_separators_and_bidi_marks_escaped() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut harness = started(root.path())?;
    let (line, reply) = call(&mut harness, "reject", SEPARATORS)?;
    assert_separators_escaped(&line);
    assert_eq!(reply["result"]["isError"], true, "{line}");
    assert_eq!(
        reply["result"]["structuredContent"]["message"], SEPARATORS,
        "{line}"
    );
    harness.close()??;
    Ok(())
}

#[test]
fn a_frame_without_such_characters_is_written_as_the_sdk_writes_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut harness = started(root.path())?;
    let text = "tab\t line\n esc\u{1b} quote\" back\\ é \u{a0} \u{200d}";
    let (line, reply) = call(&mut harness, "echo", text)?;
    assert_eq!(
        reply["result"]["structuredContent"],
        json!({ "text": text })
    );
    // serde_json's escapes for U+0000–U+001F, and the rest as it is.
    assert!(
        line.contains(r#"tab\t line\n esc\u001b quote\" back\\ é"#),
        "{line}"
    );
    assert!(line.contains("é \u{a0} \u{200d}"), "{line}");
    harness.close()??;
    Ok(())
}
