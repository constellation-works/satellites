//! The instruction IDs supplied with an item or noted during a command.

use std::sync::{Mutex, MutexGuard, PoisonError};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Instruction {
    pub(super) session: Option<String>,
    pub(super) message: Option<String>,
}

/// The notes a single-record command can add through its shared context.
#[derive(Debug, Default)]
pub(crate) struct InstructionNotes(Mutex<Instruction>);

impl InstructionNotes {
    pub(super) fn note_session(&self, id: &str) {
        let id = id.to_owned();
        self.lock().session = Some(id);
    }

    pub(super) fn note_message(&self, id: &str) {
        let id = id.to_owned();
        self.lock().message = Some(id);
    }

    pub(crate) fn into_inner(self) -> Instruction {
        self.0.into_inner().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> MutexGuard<'_, Instruction> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
