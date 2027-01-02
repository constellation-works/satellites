//! An MCP server with two tools over one in-memory tally: `tally_add`
//! changes it and is audited; `tally_show` only reads it. Both run through
//! the same chokepoint a command line would call, `cw_app::exec`.
//!
//! Run with `cargo run -p cw-mcp --example tool_pair`, then write JSON-RPC
//! lines to its standard input, or point an MCP client at the command. It
//! audits to a temporary directory, removed on exit, and returns when its
//! input closes.

use cw_app::{App, AuditMeta, Ctx, Runtime, exec};
use cw_base::{Error, Kind};
use cw_mcp::{Access, ServerInfo, Tool, ToolCall, ToolFailure, ToolReply, serve_stdio};
use serde_json::json;
use std::sync::Mutex;

/// What the program built at start: the tally.
struct State {
    tally: Mutex<u64>,
}

enum Command {
    Add(u64),
    Show,
}

/// The program's own typed error, translated once with its own codes.
#[derive(Debug, thiserror::Error)]
enum TallyError {
    #[error("cannot add zero")]
    Zero,
    #[error("adding {amount} to {current} passes the largest tally")]
    Overflow { current: u64, amount: u64 },
}

impl From<TallyError> for Error {
    fn from(error: TallyError) -> Self {
        match &error {
            TallyError::Zero => Error::new(Kind::Usage, "tally_zero", error),
            TallyError::Overflow { .. } => Error::new(Kind::Refused, "tally_overflow", error),
        }
    }
}

struct Tally;

impl App for Tally {
    type State = State;
    type Command = Command;
    type Outcome = u64;
    type Error = TallyError;

    fn audit(command: &Command) -> Option<AuditMeta> {
        match command {
            Command::Add(_) => Some(AuditMeta::new("tally add")),
            Command::Show => None,
        }
    }

    fn run(ctx: &Ctx<'_, State>, command: Command) -> Result<u64, TallyError> {
        let mut tally = ctx
            .state()
            .tally
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match command {
            Command::Add(0) => Err(TallyError::Zero),
            Command::Add(amount) => {
                // Refused before the write: the tally keeps its value.
                let next = tally.checked_add(amount).ok_or(TallyError::Overflow {
                    current: *tally,
                    amount,
                })?;
                *tally = next;
                Ok(next)
            }
            Command::Show => Ok(*tally),
        }
    }

    fn target(_: &u64) -> Option<String> {
        Some("tally".to_owned())
    }
}

/// `tally_add`'s input: its schema is derived from this type.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AddInput {
    /// How much to add; zero is refused.
    amount: u64,
}

/// `tally_show` takes no input.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ShowInput {}

/// Run one command and render it as the JSON the client receives. An audit
/// line that was not written is a warning the client reads beside the result,
/// also when the command failed.
fn run(
    runtime: &Runtime<State>,
    call: &ToolCall,
    command: Command,
) -> Result<ToolReply, ToolFailure> {
    let (result, pending) = exec::<Tally>(runtime, call.origin(), command).into_parts();
    let prepared = match result {
        Ok(tally) => Ok(ToolReply::from(json!({ "tally": tally }))),
        // Constructing the failure renders its message before audit settlement.
        Err(error) => Err(ToolFailure::from(error)),
    };
    let warning = pending.settle().map(|warning| warning.to_string());
    match prepared {
        Ok(reply) => Ok(reply.warnings(warning)),
        Err(failure) => Err(failure.warnings(warning)),
    }
}

/// A temporary directory only this user can use, whatever the umask: the kit
/// refuses a data directory that others can write to, or one below such a
/// directory.
fn scratch_dir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    builder.tempdir()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = scratch_dir()?;
    let runtime = Runtime::new(
        root.path(),
        State {
            tally: Mutex::new(0),
        },
    );
    let tools = vec![
        Tool::new::<AddInput>(
            "tally_add",
            "Add a number to the tally.",
            Access::Mutating,
            |runtime, call, input| run(runtime, call, Command::Add(input.amount)),
        ),
        Tool::new::<ShowInput>(
            "tally_show",
            "Show the tally.",
            Access::ReadOnly,
            |runtime, call, _| run(runtime, call, Command::Show),
        ),
    ];
    let info = ServerInfo::new("tally", env!("CARGO_PKG_VERSION"), "tally_internal")
        .with_instructions("Add to the tally with tally_add; read it with tally_show.");
    serve_stdio(info, runtime, tools)?;
    Ok(())
}
