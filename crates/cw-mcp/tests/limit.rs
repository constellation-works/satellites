//! What the protocol SDK refuses or leaves unanswered, so that an update
//! which moves one of these is noticed.

mod fixture;

use serde_json::json;
use std::sync::atomic::Ordering;

#[test]
fn null_arguments_are_refused_and_left_out_arguments_run() {
    let root = tempfile::tempdir().unwrap();
    let (mut harness, calls, _) = fixture::started(root.path(), "limit-client");

    let reply = harness
        .request(&fixture::call(2, "list", json!(null)))
        .unwrap();
    assert_eq!(reply["id"], 2, "{reply}");
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let reply = harness
        .request(&json!({
            "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "list" },
        }))
        .unwrap();
    assert_eq!(
        reply["result"]["structuredContent"],
        json!({"items": [1, 2, 3]}),
        "{reply}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    harness.close().unwrap().unwrap();
}

#[test]
fn a_request_past_the_line_limit_is_refused_under_its_id() {
    let root = tempfile::tempdir().unwrap();
    let (mut harness, calls, _) = fixture::started(root.path(), "limit-client");
    let text = "a".repeat(16 * 1024 * 1024);
    // Written by hand: the id and the method must come before the long part.
    let line = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"echo","arguments":{{"text":"{text}"}}}}}}"#
    );
    harness.send(&line).unwrap();
    let reply = harness.receive().unwrap();
    assert_eq!(reply["id"], 2, "{reply}");
    assert_eq!(reply["error"]["code"], -32600, "{reply}");
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    harness.close().unwrap().unwrap();
}

#[test]
fn a_line_nested_past_the_limit_gets_no_answer() {
    let root = tempfile::tempdir().unwrap();
    let (mut harness, calls, _) = fixture::started(root.path(), "limit-client");
    let deep = format!("{}{}", "[".repeat(200), "]".repeat(200));
    harness
        .send(&format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"echo","arguments":{{"text":{deep}}}}}}}"#
        ))
        .unwrap();
    // The next line the server writes answers the next request.
    let reply = harness
        .request(&fixture::call(3, "echo", json!({"text": "after"})))
        .unwrap();
    assert_eq!(reply["id"], 3, "{reply}");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    harness.close().unwrap().unwrap();
}

#[test]
fn a_cursor_is_ignored_and_every_tool_comes_in_one_page() {
    let root = tempfile::tempdir().unwrap();
    let (mut harness, _, _) = fixture::started(root.path(), "limit-client");
    let reply = harness
        .request(&json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": { "cursor": "unknown" },
        }))
        .unwrap();
    assert_eq!(reply["result"]["tools"].as_array().map(Vec::len), Some(4));
    assert!(reply["result"].get("nextCursor").is_none(), "{reply}");
    harness.close().unwrap().unwrap();
}
