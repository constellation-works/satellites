//! The parts of a lock no caller can reach at a chosen moment.

#[cfg(unix)]
mod recheck;
mod record;
