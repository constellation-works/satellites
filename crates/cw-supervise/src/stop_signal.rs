//! The stop signal value type and its signal name, shared by `run` and
//! `signal` on every target.

/// A stop signal received by the supervising process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopSignal {
    /// Terminal interrupt (`SIGINT`).
    Interrupt,
    /// Termination request (`SIGTERM`).
    Terminate,
    /// Hangup (`SIGHUP`).
    Hangup,
}

impl StopSignal {
    /// The conventional signal name: `SIGINT`, `SIGTERM` or `SIGHUP`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Interrupt => "SIGINT",
            Self::Terminate => "SIGTERM",
            Self::Hangup => "SIGHUP",
        }
    }
}
