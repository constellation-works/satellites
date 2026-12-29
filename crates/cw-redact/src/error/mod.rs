//! Failures carry no pattern, candidate value or rendered marker.

/// A refused configuration or stream chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An explicit value was empty.
    #[error("a live value must be nonempty")]
    EmptyValue,
    /// A live value was registered without a public name.
    #[error("a live value needs a public name")]
    EmptyName,
    /// A rule identifier was registered twice.
    #[error("rule identifiers must be unique")]
    DuplicateRule,
    /// A rule pattern or capture number was invalid.
    #[error("invalid rule or secret capture")]
    InvalidRule,
    /// The matcher could not be constructed.
    #[error("unable to compile the live values")]
    Matcher,
    /// A sampled marker failed the context or repeat-render check.
    #[error("unsafe redaction marker")]
    Marker,
    /// Accepting the chunk would exceed the live-value holdback budget.
    #[error("stream pending byte limit exceeded ({limit})")]
    PendingLimit {
        /// Configured maximum, in bytes.
        limit: usize,
    },
}

impl Error {
    /// Classify the failure without printing its input.
    pub fn kind(&self) -> cw_base::Kind {
        cw_base::Kind::Refused
    }
}
