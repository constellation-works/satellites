//! Every control character is escaped on the wire: the SDK writes DEL and the
//! C1 controls raw, and the server writes them as `\u00XX` instead. The
//! frames still parse and the values read back as they were.

use cw_app::{Origin, Runtime};
use cw_base::{Error, Kind};
use cw_mcp::testing::Harness;
use cw_mcp::{Access, Server, ServerInfo, Tool};
use serde_json::{Value, json};

/// DEL and the C1 controls around ordinary text, a character just outside
/// each end of the range, one beyond ASCII and a control `serde_json`
/// already escapes.
const CONTROLS: &str = "a\u{7f}b\u{80}c\u{85}d\u{9f}e\u{7e}\u{a0}é\u{1b}";

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Input {
    /// The text to say back, or to fail with.
    text: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Said(String);

fn echo(_: &Runtime<()>, _: &Origin, input: Input) -> Result<Value, Error> {
    Ok(json!({ "text": input.text }))
}

fn reject(_: &Runtime<()>, _: &Origin, input: Input) -> Result<Value, Error> {
    Err(Error::new(Kind::Refused, "rejected", Said(input.text)))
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

/// Nothing in `line` is left raw but the ASCII a JSON encoder keeps.
fn assert_escaped(line: &str) {
    assert!(
        !line.contains(|character: char| matches!(character, '\u{7f}'..='\u{9f}')),
        "{line:?}"
    );
    for escape in ["\\u007f", "\\u0080", "\\u0085", "\\u009f"] {
        assert!(line.contains(escape), "{escape} in {line:?}");
    }
    // serde_json's own escape for ESC, a neighbour on each side, and é.
    assert!(line.contains("\\u001b"), "{line:?}");
    assert!(line.contains("\u{7e}\u{a0}é"), "{line:?}");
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
fn a_frame_without_such_characters_is_written_as_the_sdk_writes_it() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut harness = started(root.path())?;
    let text = "tab\t line\n esc\u{1b} quote\" back\\ é \u{a0} \u{2028}";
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
    assert!(line.contains("é \u{a0} \u{2028}"), "{line}");
    harness.close()??;
    Ok(())
}
