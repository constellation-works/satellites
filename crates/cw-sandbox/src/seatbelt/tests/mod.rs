//! The private parts of Seatbelt: how a trial's ending is read, and that a
//! rule's filter reads as its glob does. Everything a caller can reach is
//! tested through the public API in `tests/seatbelt*.rs`.

mod probe;
#[cfg(target_os = "macos")]
mod rule_filter;
