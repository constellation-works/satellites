//! What a tool's function learns about the call it answers.

use cw_app::Origin;

/// One call of a tool, as its function sees it beside the parsed input.
///
/// Only the server makes one. Its fields are private, so that a later release
/// can say more about a call without a change to any function.
#[derive(Debug, Clone)]
pub struct ToolCall {
    origin: Origin,
}

impl ToolCall {
    pub(crate) fn new(origin: Origin) -> Self {
        Self { origin }
    }

    /// Who called: the MCP surface, and the client's name from its handshake
    /// exactly as it sent it. A program passes this to `cw_app::exec`.
    #[must_use]
    pub fn origin(&self) -> &Origin {
        &self.origin
    }
}
