//! How much of a stream is kept, and what happens past that.

/// The most bytes of one stream a run keeps, and what happens past that.
///
/// Caps are per stream and per call. Both policies return the captured
/// prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cap {
    limit: usize,
    overflow: Overflow,
}

impl Cap {
    /// Keep the first `limit` bytes; read and discard the rest, so the child
    /// never blocks on a full pipe.
    #[must_use]
    pub const fn truncate(limit: usize) -> Self {
        Self {
            limit,
            overflow: Overflow::Truncate,
        }
    }

    /// Keep the first `limit` bytes; after the cap is crossed, attempt a
    /// final `SIGKILL` sweep of the process group.
    ///
    /// The outcome depends on what the watcher selects first, not on when the
    /// cap is crossed. The run reports
    /// [`End::OutputLimit`](crate::End::OutputLimit) when the watcher receives
    /// the overflow notice before it selects a deadline. When the watcher
    /// selects the leader's own exit instead, the run falls back to the
    /// captures and also reports `OutputLimit` if any kill-capped stream is
    /// marked truncated, including a cap crossed during cleanup. A cap crossed,
    /// or a notice queued but not yet received, when the watcher selects the
    /// deadline does not change that choice: the run keeps
    /// [`End::TimedOut`](crate::End::TimedOut) and returns the capture marked
    /// `truncated`. A held stop signal observed before the final outcome takes
    /// precedence over all three as
    /// [`End::Interrupted`](crate::End::Interrupted). Check
    /// [`Outcome::swept`](crate::Outcome::swept) to verify cleanup.
    #[must_use]
    pub const fn kill(limit: usize) -> Self {
        Self {
            limit,
            overflow: Overflow::Kill,
        }
    }

    /// The most bytes kept.
    #[must_use]
    pub const fn limit(self) -> usize {
        self.limit
    }

    /// What happens past the limit.
    #[must_use]
    pub const fn overflow(self) -> Overflow {
        self.overflow
    }
}

/// What a run does once a stream passes its [`Cap`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overflow {
    /// Keep reading and discarding, and mark the stream truncated. The child
    /// runs on to its exit or its deadline.
    Truncate,
    /// Attempt a final `SIGKILL` sweep of the whole group after the cap is
    /// crossed. This requests cleanup but does not guarantee it.
    ///
    /// The outcome depends on what the watcher selects first, not on when the
    /// cap is crossed. The run reports
    /// [`End::OutputLimit`](crate::End::OutputLimit) when the watcher receives
    /// the overflow notice before it selects a deadline. When the watcher
    /// selects the leader's own exit instead, the run falls back to the
    /// captures and also reports `OutputLimit` if any kill-capped stream is
    /// marked truncated, including a cap crossed during cleanup. A cap crossed,
    /// or a notice queued but not yet received, when the watcher selects the
    /// deadline does not change that choice: the run keeps
    /// [`End::TimedOut`](crate::End::TimedOut) and returns the capture marked
    /// `truncated`. A held stop signal observed before the final outcome takes
    /// precedence over all three as
    /// [`End::Interrupted`](crate::End::Interrupted). Check
    /// [`Outcome::swept`](crate::Outcome::swept) to verify cleanup.
    Kill,
}
