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

#[derive(Debug)]
struct OrderedFailure {
    path: std::path::PathBuf,
    observed: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    break_audit: bool,
}

#[expect(
    clippy::disallowed_methods,
    reason = "fixture inspects and disrupts the audit file to test settlement ordering"
)]
impl std::fmt::Display for OrderedFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lines = std::fs::read_to_string(&self.path).map_err(|_| std::fmt::Error)?;
        self.observed
            .store(lines.lines().count(), std::sync::atomic::Ordering::SeqCst);
        if self.break_audit {
            std::fs::rename(&self.path, self.path.with_extension("saved"))
                .map_err(|_| std::fmt::Error)?;
            std::fs::create_dir(&self.path).map_err(|_| std::fmt::Error)?;
        }
        formatter.write_str("ordered failure")
    }
}

impl std::error::Error for OrderedFailure {}

impl From<OrderedFailure> for Error {
    fn from(error: OrderedFailure) -> Self {
        Error::new(Kind::Refused, "ordered_failure", error)
    }
}

struct OrderedApp;

impl cw_app::App for OrderedApp {
    type State = (
        std::path::PathBuf,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        bool,
    );
    type Command = ();
    type Outcome = ();
    type Error = OrderedFailure;

    fn audit(_: &()) -> Option<cw_app::AuditMeta> {
        Some(cw_app::AuditMeta::new("ordered failure"))
    }

    fn run(ctx: &cw_app::Ctx<'_, Self::State>, _: ()) -> Result<(), OrderedFailure> {
        Err(OrderedFailure {
            path: ctx.state().0.clone(),
            observed: ctx.state().1.clone(),
            break_audit: ctx.state().2,
        })
    }
}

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

#[test]
fn failed_command_renders_before_audit_settlement_at_the_boundary() -> TestResult {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    for break_audit in [false, true] {
        let mut builder = tempfile::Builder::new();
        #[cfg(unix)]
        builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
        let root = builder.tempdir()?;
        let observed = Arc::new(AtomicUsize::new(0));
        let runtime = Runtime::new(
            root.path(),
            (
                root.path().join("audit.jsonl"),
                observed.clone(),
                break_audit,
            ),
        );
        let tool = Tool::new::<Input>("ordered", "Fail.", Access::Mutating, |runtime, call, _| {
            let (result, pending) =
                cw_app::exec::<OrderedApp>(runtime, call.origin(), ()).into_parts();
            let prepared = result
                .map(|()| ToolReply::from(json!({})))
                .map_err(ToolFailure::from);
            let warning = pending.settle().map(|warning| warning.to_string());
            prepared
                .map(|reply| reply.warnings(warning.clone()))
                .map_err(|failure| failure.warnings(warning))
        });
        let server = Server::new(
            ServerInfo::new("order", "0.1", "panic"),
            runtime,
            vec![tool],
        )?;
        let mut harness = Harness::start(server)?;
        harness.initialize("client")?;
        let reply = harness.request(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "ordered", "arguments": {"warnings": []}},
        }))?;
        harness.close()??;
        let result = &reply["result"];
        assert_eq!(
            observed.load(Ordering::SeqCst),
            1,
            "render must precede the outcome line"
        );
        assert_eq!(result["isError"], true);
        let payload = &result["structuredContent"];
        assert_eq!(payload["code"], "ordered_failure");
        assert_eq!(payload["message"], "ordered failure");
        assert_eq!(payload["kind"], "refused");
        assert_eq!(payload["retryable"], false);
        assert_eq!(payload.get("warnings").is_some(), break_audit);
        if break_audit {
            assert_eq!(payload["warnings"].as_array().map(Vec::len), Some(1));
        }
    }
    Ok(())
}
