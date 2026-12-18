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
    /// final `SIGKILL` sweep of the process group. The run reports
    /// [`End::OutputLimit`](crate::End::OutputLimit) when the cap is crossed
    /// before the watcher selects a deadline, and also when the leader has
    /// exited on its own and the cap is crossed during cleanup. A deadline the
    /// watcher selected first keeps [`End::TimedOut`](crate::End::TimedOut),
    /// even when the cap is crossed during that timeout's cleanup. A held stop
    /// signal observed before the outcome is selected takes precedence as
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
    /// crossed. This requests cleanup but does not guarantee it. The run
    /// reports [`End::OutputLimit`](crate::End::OutputLimit) when the cap is
    /// crossed before the watcher selects a deadline, and also when the leader
    /// has exited on its own and the cap is crossed during cleanup. A deadline
    /// the watcher selected first keeps
    /// [`End::TimedOut`](crate::End::TimedOut), even when the cap is crossed
    /// during that timeout's cleanup. A held stop signal observed before the
    /// outcome is selected takes precedence as
    /// [`End::Interrupted`](crate::End::Interrupted). Check
    /// [`Outcome::swept`](crate::Outcome::swept) to verify cleanup.
    Kill,
}
