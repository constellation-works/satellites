//! Shared SQLite primitives used by connections and migrations.

mod checkpoint;
mod deadline;
mod pragma;

pub(crate) use checkpoint::{CheckpointAttempt, try_checkpoint_truncate_once};
pub(crate) use deadline::{Deadline, WaitSwitch};
pub(crate) use pragma::{get as get_pragma, set as set_pragma, user_version};
