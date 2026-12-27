//! Properties of the input path with arbitrary and cut-off messages, and of
//! the tool error every error kind maps to.
//!
//! Every run draws the same cases from a fixed seed.

#![allow(clippy::expect_used, reason = "tests assert fixture setup")]

use cw_app::Runtime;
use cw_base::{Error, Kind};
use cw_mcp::testing::Harness;
use cw_mcp::{Access, Server, ServerInfo, Tool};
use proptest::collection::vec;
use proptest::prelude::{Just, any};
use proptest::prop_oneof;
use proptest::sample::{Index, select};
use proptest::strategy::Strategy;
use proptest::test_runner::{Config, RngSeed, TestCaseError, TestCaseResult, TestRunner};
use proptest::{prop_assert, prop_assert_eq};
use serde_json::{Value, json};
use std::time::Duration;

const SEED: u64 = 0x39115;

/// The id of the call that must be answered after the bad messages. No
/// generated message uses it.
const AFTER: &str = "after";

/// How long any one line may take.
const DEADLINE: Duration = Duration::from_secs(10);

const KINDS: [(Kind, &str); 9] = [
    (Kind::Usage, "usage"),
    (Kind::NotFound, "not_found"),
    (Kind::Refused, "refused"),
    (Kind::Busy, "busy"),
    (Kind::Corrupt, "corrupt"),
    (Kind::Incompatible, "incompatible"),
    (Kind::Config, "config"),
    (Kind::Io, "io"),
    (Kind::Internal, "internal"),
];

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct FailInput {
    kind: usize,
    message: String,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Failed(String);

fn check<S: Strategy>(cases: u32, strategy: &S, test: impl Fn(S::Value) -> TestCaseResult) {
    let mut runner = TestRunner::new(Config {
        cases,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..Config::default()
    });
    if let Err(error) = runner.run(strategy, test) {
        panic!("property failed with seed {SEED:#x}: {error}");
    }
}

fn fail(error: impl std::fmt::Display) -> TestCaseError {
    TestCaseError::fail(error.to_string())
}

fn harness(root: &std::path::Path) -> Result<Harness, TestCaseError> {
    let tool = Tool::new::<FailInput>("fail", "Fail.", Access::ReadOnly, |_, _, input| {
        let (kind, _) = KINDS[input.kind % KINDS.len()];
        Err(Error::new(kind, "made_to_fail", Failed(input.message)).into())
    });
    let info = ServerInfo::new("property", "0.1.0", "property_panicked");
    let server = Server::new(info, Runtime::new(root, ()), vec![tool]).map_err(fail)?;
    Harness::with_deadline(server, DEADLINE).map_err(fail)
}

fn call(id: &Value, kind: usize, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": "fail", "arguments": { "kind": kind, "message": message } },
    })
}

/// A scalar or small container that may stand where a field is expected.
fn value() -> impl Strategy<Value = Value> {
    let scalar = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        "[^\n]{0,12}".prop_map(Value::from),
        select(vec![
            "2.0",
            "tools/call",
            "tools/list",
            "initialize",
            "ping",
            "notifications/cancelled",
            "fail",
        ])
        .prop_map(Value::from),
    ];
    scalar.prop_recursive(3, 12, 3, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..3).prop_map(Value::from),
            vec(("[a-zA-Z_]{0,8}", inner), 0..3)
                .prop_map(|fields| Value::Object(fields.into_iter().collect())),
        ]
    })
}

/// One line: any text, any JSON, a message with arbitrary fields, or a valid
/// call cut off.
fn line() -> impl Strategy<Value = String> {
    let shaped = vec(
        (
            select(vec!["jsonrpc", "id", "method", "params", "result", "error"]),
            value(),
        ),
        0..5,
    )
    .prop_map(|fields| {
        Value::Object(
            fields
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
        )
        .to_string()
    });
    let cut = (any::<Index>(), "[^\n]{0,12}").prop_map(|(at, message)| {
        let whole = call(&json!(7), 0, &message).to_string();
        let mut end = at.index(whole.len());
        while !whole.is_char_boundary(end) {
            end -= 1;
        }
        whole[..end].to_owned()
    });
    prop_oneof![
        "[^\n]{0,80}",
        value().prop_map(|value| value.to_string()),
        shaped,
        cut,
    ]
}

#[test]
fn a_call_after_bad_messages_is_still_answered() {
    check(128, &vec(line(), 1..8), |lines| {
        let root = tempfile::tempdir().map_err(fail)?;
        let mut harness = harness(root.path())?;
        harness.initialize("property-client").map_err(fail)?;
        for line in &lines {
            harness.send(line).map_err(fail)?;
        }
        harness
            .send(&call(&json!(AFTER), 0, "still here").to_string())
            .map_err(fail)?;
        loop {
            let reply = harness.receive().map_err(fail)?;
            if reply["id"] == AFTER {
                prop_assert_eq!(
                    &reply["result"]["structuredContent"]["message"],
                    "still here"
                );
                break;
            }
            prop_assert!(
                reply.get("result").is_some() || reply.get("error").is_some(),
                "{}",
                reply
            );
        }
        harness.close().map_err(fail)?.map_err(fail)?;
        Ok(())
    });
}

#[test]
fn bad_messages_before_the_handshake_end_in_an_answer_or_a_clean_end() {
    check(128, &vec(line(), 0..6), |lines| {
        let root = tempfile::tempdir().map_err(fail)?;
        let mut harness = harness(root.path())?;
        for line in &lines {
            // The server may already have ended the session.
            if harness.send(line).is_err() {
                break;
            }
        }
        match harness.close().map_err(fail)? {
            Ok(()) | Err(cw_mcp::Error::Connection { .. }) => Ok(()),
            Err(other) => Err(fail(other)),
        }
    });
}

#[test]
fn every_error_kind_reaches_the_client_under_its_name() {
    check(
        64,
        &(0..KINDS.len(), any::<String>()),
        |(index, message)| {
            let root = tempfile::tempdir().map_err(fail)?;
            let mut harness = harness(root.path())?;
            harness.initialize("property-client").map_err(fail)?;
            let reply = harness
                .request(&call(&json!(2), index, &message))
                .map_err(fail)?;
            let (kind, name) = KINDS[index];
            prop_assert_eq!(&reply["result"]["isError"], true);
            prop_assert_eq!(
                &reply["result"]["structuredContent"],
                &json!({
                    "code": "made_to_fail",
                    "message": message,
                    "kind": name,
                    "retryable": kind == Kind::Busy,
                })
            );
            harness.close().map_err(fail)?.map_err(fail)?;
            Ok(())
        },
    );
}
