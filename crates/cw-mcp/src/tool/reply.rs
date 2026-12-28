//! What a tool's function answers: a reply or a failure, each with the
//! warnings the client should read beside it.

use cw_base::Error;
use serde_json::Value;

/// A tool that succeeded: the JSON its client receives, which is the same
/// payload the program's `--json` prints, and any warnings.
///
/// ```
/// use cw_mcp::ToolReply;
/// use serde_json::json;
///
/// let reply = ToolReply::from(json!({ "id": 7 }))
///     .warnings(Some("the audit line was not written"));
/// // The client reads {"id": 7, "warnings": ["the audit line was not written"]}.
/// # let _ = reply;
/// ```
#[derive(Debug, Clone)]
pub struct ToolReply {
    value: Value,
    warnings: Vec<Value>,
}

impl ToolReply {
    /// Add `warnings` after those already added. Each is text or a record of
    /// the program's own. An `Option` is a list of none or one.
    ///
    /// The client reads them in the field `warnings` of the answer, after
    /// those the payload carries there itself. With none, the answer is the
    /// payload as it is.
    #[must_use]
    pub fn warnings(mut self, warnings: impl IntoIterator<Item = impl Into<Value>>) -> Self {
        self.warnings.extend(warnings.into_iter().map(Into::into));
        self
    }

    pub(crate) fn into_parts(self) -> (Value, Vec<Value>) {
        (self.value, self.warnings)
    }
}

impl From<Value> for ToolReply {
    fn from(value: Value) -> Self {
        Self {
            value,
            warnings: Vec::new(),
        }
    }
}

/// A tool that failed: the program's own [`cw_base::Error`], with its own
/// code, and any warnings. `?` makes one of an error. The error payload,
/// including its message, is rendered when the failure is constructed.
///
/// ```
/// use cw_base::{Error, Kind};
/// use cw_mcp::ToolFailure;
///
/// #[derive(Debug, thiserror::Error)]
/// #[error("cannot add zero")]
/// struct Zero;
///
/// let error = Error::new(Kind::Usage, "tally_zero", Zero);
/// let failure = ToolFailure::from(error).warnings(Some("the audit line was not written"));
/// # let _ = failure;
/// ```
#[derive(Debug)]
pub struct ToolFailure {
    error: Value,
    warnings: Vec<Value>,
}

impl ToolFailure {
    /// Add `warnings` after those already added. Each is text or a record of
    /// the program's own. An `Option` is a list of none or one.
    ///
    /// The client reads them in the field `warnings` beside the error's code
    /// and message: that a command failed does not say whether its audit line
    /// was written.
    #[must_use]
    pub fn warnings(mut self, warnings: impl IntoIterator<Item = impl Into<Value>>) -> Self {
        self.warnings.extend(warnings.into_iter().map(Into::into));
        self
    }

    pub(crate) fn into_parts(self) -> (Value, Vec<Value>) {
        (self.error, self.warnings)
    }
}

impl From<Error> for ToolFailure {
    fn from(error: Error) -> Self {
        Self {
            error: crate::payload::tool_error(&error),
            warnings: Vec::new(),
        }
    }
}
