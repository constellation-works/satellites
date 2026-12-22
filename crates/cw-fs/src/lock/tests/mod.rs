//! The parts of a lock no caller can reach at a chosen moment.

mod poll;
#[cfg(unix)]
mod recheck;
mod record;
