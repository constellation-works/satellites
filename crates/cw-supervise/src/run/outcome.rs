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
    /// For a spawned child, nothing but the leader was left in its group, and
    /// the leader was reaped. This is the verification result of the cleanup
    /// attempt, not a record that cleanup was attempted. Also `true` if a held
    /// signal prevented the child from starting.
    ///
    /// On macOS the kernel's list of the group's members decides: the exited,
    /// unreaped leader must be the only one, within 2 s. A member this process
    /// may not signal, or a killed one that its own parent outside the group
    /// has not reaped, makes this `false`. On Linux a `SIGKILL` that the group
    /// took is enough: the kernel reports it as sent once any member got it, so
    /// members this process may not signal can be left alive.
    ///
    /// `false` also when the leader had moved to another group, or was still
    /// pending at the final nonblocking wait. The shared collector retains
    /// pending leaders. Later collection does not change this result.
    ///
    /// A descendant that left the group, with `setsid` or `setpgid`, is not
    /// seen and does not make this `false`.
    pub swept: bool,
}

/// Why a run ended. See [`Outcome::swept`] for the result of the final sweep
/// and reap.
#[derive(Debug)]
pub enum End {
    /// The leader exited on its own, with this status. A signal that ended it
    /// is in the status too.
    Exited(ExitStatus),
    /// The deadline passed. The supervisor attempts `SIGTERM` and `SIGCONT`,
    /// waits up to the grace, then attempts the final `SIGKILL` sweep.
    /// See [`Outcome::swept`] for the cleanup verification result.
    TimedOut,
    /// A stream under [`Cap::kill`](crate::Cap::kill) passed its cap. The
    /// final sweep is attempted, but stopping the group is not guaranteed.
    /// Reported when the watcher receives the overflow notice before it
    /// selects a deadline, or when it selects the leader's own exit and a
    /// kill-capped capture is truncated. A deadline the watcher selects keeps
    /// [`TimedOut`](Self::TimedOut) even if the cap was already crossed or its
    /// notice is still unreceived; the capture is then marked `truncated`. A
    /// held stop signal observed before the final outcome takes precedence and
    /// produces [`Interrupted`](Self::Interrupted). See [`Outcome::swept`] for
    /// the cleanup verification result.
    OutputLimit,
    /// The supervising process received a held stop signal. The watcher may
    /// have triggered a polite stop, the signal may have been noticed during
    /// cleanup, or it may have prevented the child from starting.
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
