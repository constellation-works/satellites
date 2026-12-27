//! The warnings a tool adds, as the client reads them: beside a result of any
//! shape, beside a failure, and not there at all without any.

use cw_app::Runtime;
use cw_base::{Error, Kind};
use cw_mcp::testing::Harness;
use cw_mcp::{Access, Server, ServerInfo, Tool, ToolFailure, ToolReply};
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct Input {
    /// The JSON to answer with, or to fail without.
    payload: Option<Value>,
    /// The warnings to add.
    warnings: Vec<Value>,
}

#[derive(Debug, thiserror::Error)]
#[error("failed as asked")]
struct Failed;

fn structured_answer(payload: Option<Value>, warnings: &Value) -> Result<Value, String> {
    let tool = Tool::new::<Input>(
        "answer",
        "Answer.",
        Access::ReadOnly,
        |_, _, input| match input.payload {
            Some(payload) => Ok(ToolReply::from(payload).warnings(input.warnings)),
            None => Err(
                ToolFailure::from(Error::new(Kind::Refused, "as_asked", Failed))
                    .warnings(input.warnings),
            ),
        },
    );
    let failed = payload.is_none();
    let answer = || -> Result<Value, Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let info = ServerInfo::new("warnings", "0.1.0", "warnings_panicked");
        let server = Server::new(info, Runtime::new(root.path(), ()), vec![tool])?;
        let mut harness = Harness::start(server)?;
        harness.initialize("warnings-client")?;
        let reply = harness.request(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {
                "name": "answer",
                "arguments": { "payload": payload, "warnings": warnings },
            },
        }))?;
        harness.close()??;
        Ok(reply)
    };
    let reply = answer().map_err(|error| error.to_string())?;
    let result = &reply["result"];
    if (result["isError"] == true) != failed {
        return Err(format!("isError: {reply}"));
    }
    // A client that reads the text gets the same record.
    let text = result["content"][0]["text"].as_str().unwrap_or_default();
    let read: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    if read != result["structuredContent"] {
        return Err(format!("the text differs: {reply}"));
    }
    Ok(read)
}

#[test]
fn an_answer_without_warnings_is_the_payload_as_it_is() -> TestResult {
    let none = json!([]);
    for (payload, record) in [
        (json!({"id": 1}), json!({"id": 1})),
        (json!({"warnings": []}), json!({"warnings": []})),
        (json!({"warnings": "own"}), json!({"warnings": "own"})),
        (json!([1, 2]), json!({"items": [1, 2]})),
        (json!("done"), json!({"value": "done"})),
    ] {
        assert_eq!(structured_answer(Some(payload), &none)?, record);
    }
    assert_eq!(
        structured_answer(None, &none)?,
        json!({
            "code": "as_asked", "message": "failed as asked",
            "kind": "refused", "retryable": false,
        })
    );
    Ok(())
}

#[test]
fn warnings_stand_beside_a_result_of_any_shape() -> TestResult {
    let two = json!(["no audit line", {"record": "note 2"}]);
    for (payload, record) in [
        (json!({"id": 1}), json!({"id": 1, "warnings": two})),
        (json!([1, 2]), json!({"items": [1, 2], "warnings": two})),
        (json!([]), json!({"items": [], "warnings": two})),
        (json!("done"), json!({"value": "done", "warnings": two})),
        (json!({"warnings": null}), json!({"warnings": two})),
    ] {
        assert_eq!(structured_answer(Some(payload), &two)?, record);
    }
    Ok(())
}

#[test]
fn a_payloads_own_warnings_come_first_and_none_is_lost() -> TestResult {
    let one = json!(["added"]);
    for (own, all) in [
        (json!(["own"]), json!(["own", "added"])),
        (json!([]), json!(["added"])),
        (json!("own"), json!(["own", "added"])),
        (json!({"count": 2}), json!([{"count": 2}, "added"])),
    ] {
        assert_eq!(
            structured_answer(Some(json!({"warnings": own})), &one)?,
            json!({"warnings": all})
        );
    }
    Ok(())
}

#[test]
fn a_failure_carries_its_warnings_beside_the_error() -> TestResult {
    assert_eq!(
        structured_answer(None, &json!(["no audit line"]))?,
        json!({
            "code": "as_asked", "message": "failed as asked",
            "kind": "refused", "retryable": false,
            "warnings": ["no audit line"],
        })
    );
    Ok(())
}
