//! What building a server refuses.

#[expect(
    dead_code,
    reason = "this test binary uses only part of the shared fixture"
)]
mod fixture;

use cw_app::Runtime;
use cw_mcp::{Access, Error, Server, ServerInfo, Tool};
use serde_json::json;

/// Every case by name, with no wildcard: this stops compiling when the enum gains a case or becomes
/// `#[non_exhaustive]`, as a program's own code table is meant to.
const fn code(error: &Error) -> &'static str {
    match error {
        Error::DuplicateTool { .. } => "duplicate_tool",
        Error::InputSchema { .. } => "input_schema",
        Error::Panicked { .. } => "panicked",
        Error::Runtime(_) => "runtime",
        Error::Connection(_) => "connection",
    }
}

#[test]
fn two_tools_under_one_name_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let mut tools = fixture::tools();
    tools.push(Tool::new::<fixture::NoInput>(
        "echo",
        "A second echo.",
        Access::ReadOnly,
        |_, _, _| Ok(json!({}).into()),
    ));
    let info = ServerInfo::new("fixture", "1.2.3", fixture::PANIC_CODE);
    let refused = Server::new(
        info,
        Runtime::new(root.path(), fixture::Calls::default()),
        tools,
    );
    match refused {
        Err(error) => {
            assert_eq!(code(&error), "duplicate_tool");
            assert!(matches!(error, Error::DuplicateTool { name, .. } if name == "echo"));
        }
        Ok(server) => panic!("expected DuplicateTool, got {server:?}"),
    }
}
