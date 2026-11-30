//! What a run returns.

use std::process::ExitStatus;

/// How a run ended, with what each stream gave.
#[derive(Debug)]
#[must_use]
pub struct Outcome {
    /// Why the run ended.
    pub end: End,
    /// What the child wrote to stdout, or the interleaved log of both streams
    /// when the run was [`combined`](crate::Run::combined).
    pub stdout: Captured,
    /// What the child wrote to stderr; empty and complete when the run was
    /// [`combined`](crate::Run::combined).
    pub stderr: Captured,
    /// The final `SIGKILL` reached the group and the leader was reaped,
    /// or a held signal prevented the child from starting.
    ///
    /// `false` when cleanup failed or could not be verified: the group
    /// signal was refused (the leader left the group while alive, or a
    /// member this process may not signal may be alive), or the leader was
    /// still alive 2 s after its own `SIGKILL`. Such a leader is left
    /// unreaped rather than waited for without bound, and stays a zombie
    /// once it exits, until the calling process exits; only a leader this
    /// process may not kill gets there.
    ///
    /// On macOS a group whose only member is the exited, unreaped leader
    /// refuses a signal with the same error (`EPERM`) as one holding a member
    /// this process may not signal, so a run whose leader exited before the
    /// sweep reports `false` there even when nothing was left. `true` cannot
    /// vouch for a member this process may not signal either: the kernel
    /// reports a group signal as sent once any member got it.
    pub swept: bool,
}

/// Why a run ended. If a child started, the group has been sent `SIGKILL`
/// and the leader reaped unless [`Outcome::swept`] says otherwise.
#[derive(Debug)]
pub enum End {
    /// The leader exited on its own, with this status. A signal that ended it
    /// is in the status too.
    Exited(ExitStatus),
    /// The deadline passed. The group got `SIGTERM`, `SIGCONT`, the grace,
    /// then `SIGKILL`.
    TimedOut,
    /// A stream under [`Cap::kill`](crate::Cap::kill) passed its cap, and the
    /// group was stopped.
    OutputLimit,
    /// The supervising process received a held stop signal. The group
    /// was stopped as at the deadline, or no child was started if the
    /// signal was already held when the run began.
    Interrupted(StopSignal),
}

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

/// The bytes read from one stream, and whether anything is missing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Captured {
    /// The bytes kept, at most the stream's cap.
    pub bytes: Vec<u8>,
    /// The stream wrote more than its cap; what followed was discarded.
    pub truncated: bool,
    /// Reading ended as it should: at end of file, or at a
    /// [`Cap::kill`](crate::Cap::kill) cap. `false` when the pipe was still
    /// held 2 s after the sweep (a process that left the group has it) or a
    /// read failed: `bytes` is then what was read so far, not the whole
    /// output.
    pub complete: bool,
}
