//! The record of one command between its start and its outcome.

use std::fmt;
use std::time::{Duration, Instant};
use time::OffsetDateTime;

use super::instruction::Instruction;
use super::itemized::Live;
use super::line::{Phase, Record, Status};
use super::log::AuditLog;
use super::meta::AuditMeta;
use crate::error::{Error, Result};
use crate::origin::Origin;

/// The outcome of an audited command, waiting to be written.
///
/// [`crate::exec()`] returns it inside a [`crate::Finished`]: the surface
/// renders the command's result first, then calls [`Pending::settle`],
/// which writes the outcome and hands back any failure as a warning to print.
/// Dropping an unsettled record still attempts to write a known outcome.
/// A command that never returned leaves only its started line. Read-only
/// commands and commands refused before starting have no pending outcome.
///
/// An itemized command's record holds the outcomes of every item it
/// admitted (none, when it admitted nothing).
///
/// Its `Debug` output names the command and nothing else of the record.
#[must_use = "settle the record after rendering, so a failure to write it can be reported"]
#[derive(Debug)]
pub struct Pending {
    entry: Option<Owed>,
}

impl Pending {
    /// No pending audit outcome.
    pub(crate) fn none() -> Self {
        Self { entry: None }
    }

    /// The pending outcomes of an itemized command that has run.
    pub(crate) fn itemized(live: Live) -> Self {
        Self {
            entry: Some(Owed::Itemized(Box::new(live))),
        }
    }

    /// Write the started line before the command can run. `subject` is the
    /// id of the record the command is aimed at, when the app resolved one;
    /// the started line carries it as the target.
    pub(crate) fn start(
        log: AuditLog,
        wait: Duration,
        meta: AuditMeta,
        subject: Option<String>,
        at: OffsetDateTime,
        origin: &Origin,
    ) -> Result<Self, cw_base::Error> {
        let id = fresh_id()?;
        let record = Record {
            at: cw_base::time::format_rfc3339(at)
                .map_err(Error::from)
                .map_err(start_error)?,
            surface: Some(origin.surface().as_str().to_owned()),
            self_reported_actor: origin.actor().map(str::to_owned),
            euid: None,
            command: meta.command().to_owned(),
            status: Status::Unknown,
            target: subject,
            instruction_session: None,
            instruction_message: None,
            error_code: None,
            duration_ms: None,
        };
        log.append_phase(&record, &Phase::Started { id: id.clone() }, wait)
            .map_err(start_error)?;
        Ok(Self {
            entry: Some(Owed::Single(Box::new(Entry {
                log,
                wait,
                started: Instant::now(),
                command: meta.command(),
                outcome: Phase::Outcome { id },
                record,
            }))),
        })
    }

    /// Whether a started audit line was written for the command. An itemized
    /// command is audited once it admitted an item.
    #[must_use]
    pub fn is_audited(&self) -> bool {
        match &self.entry {
            Some(Owed::Single(_)) => true,
            Some(Owed::Itemized(live)) => live.admitted() > 0,
            None => false,
        }
    }

    /// How many items an itemized command admitted: `0` for a command that
    /// is not itemized or admitted nothing.
    #[must_use]
    pub fn admitted(&self) -> usize {
        match &self.entry {
            Some(Owed::Itemized(live)) => live.admitted(),
            Some(Owed::Single(_)) | None => 0,
        }
    }

    /// Record how the command ended: on success the record it acted on, if
    /// it names one (otherwise the started line's subject stays); on failure
    /// the stable error code, with the subject kept beside it. Either outcome
    /// keeps the instruction IDs noted during the run.
    pub(crate) fn mark(
        &mut self,
        result: std::result::Result<Option<String>, &'static str>,
        instruction: Instruction,
    ) {
        let Some(Owed::Single(entry)) = self.entry.as_mut() else {
            return;
        };
        let record = &mut entry.record;
        record.duration_ms =
            Some(u64::try_from(entry.started.elapsed().as_millis()).unwrap_or(u64::MAX));
        record.instruction_session = instruction.session;
        record.instruction_message = instruction.message;
        match result {
            Ok(target) => {
                record.status = Status::Success;
                if target.is_some() {
                    record.target = target;
                }
            }
            Err(code) => {
                record.status = Status::Failure;
                record.error_code = Some(code.to_owned());
            }
        }
    }

    /// Write the outcome after the surface has rendered the result. A failure
    /// comes back as the warning for the surface to print; it never fails
    /// the command, which already ran. `None` when the line was written or
    /// the command is not audited.
    #[must_use = "a failure to write the audit line is for the surface to print"]
    pub fn settle(mut self) -> Option<AuditWarning> {
        match self.entry.take()? {
            Owed::Single(entry) => entry.write_outcome().err().map(|error| AuditWarning {
                command: entry.command,
                error,
            }),
            Owed::Itemized(live) => {
                let command = live.command();
                live.write_outcomes()
                    .err()
                    .map(|error| AuditWarning { command, error })
            }
        }
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        // A surface may drop a known outcome before settling. The start on
        // disk still records the attempt if the outcome cannot be written.
        match self.entry.take() {
            Some(Owed::Single(entry)) => {
                let _ = entry.write_outcome();
            }
            Some(Owed::Itemized(live)) => {
                let _ = live.write_outcomes();
            }
            None => {}
        }
    }
}

#[derive(Debug)]
enum Owed {
    Single(Box<Entry>),
    Itemized(Box<Live>),
}

struct Entry {
    log: AuditLog,
    wait: Duration,
    started: Instant,
    command: &'static str,
    outcome: Phase,
    record: Record,
}

impl Entry {
    fn write_outcome(&self) -> Result<()> {
        if self.record.status == Status::Unknown {
            return Ok(());
        }
        self.log
            .append_phase(&self.record, &self.outcome, self.wait)
    }
}

/// The command only: the record's texts are guarded when its line is encoded.
impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("command", &self.command)
            .finish_non_exhaustive()
    }
}

/// An audit outcome that could not be written. A warning for the surface to
/// print, never a failure of the command.
#[derive(Debug)]
pub struct AuditWarning {
    command: &'static str,
    error: Error,
}

impl AuditWarning {
    /// The command whose line was not written.
    #[must_use]
    pub fn command(&self) -> &'static str {
        self.command
    }

    /// Why it was not written.
    #[must_use]
    pub fn error(&self) -> &Error {
        &self.error
    }

    /// The error, for a surface that wraps it with its own code.
    #[must_use]
    pub fn into_error(self) -> Error {
        self.error
    }
}

impl fmt::Display for AuditWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the audit outcome for `{}` was not written: {}",
            self.command, self.error
        )
    }
}

/// A fresh 128-bit id, as 32 lowercase hex digits.
pub(super) fn fresh_id() -> Result<String, cw_base::Error> {
    let mut random = [0; 16];
    getrandom::fill(&mut random)
        .map_err(|error| cw_base::Error::new(cw_base::Kind::Internal, "audit_id_failed", error))?;
    Ok(format!("{:032x}", u128::from_be_bytes(random)))
}

pub(super) fn start_error(error: Error) -> cw_base::Error {
    cw_base::Error::new(error.kind(), "audit_start_failed", error)
}
