//! The error as a program that wraps it sees it.

use cw_git::{Error, Rev};

/// Every case by name, with no wildcard: this stops compiling when the enum gains a case or becomes
/// `#[non_exhaustive]`, as a program's own code table is meant to.
const fn code(error: &Error) -> &'static str {
    match error {
        Error::RevInvalid { .. } => "rev_invalid",
        Error::RevUnknown { .. } => "rev_unknown",
        Error::NotDirectory { .. } => "not_directory",
        Error::NotFile { .. } => "not_file",
        Error::ObjectMissing { .. } => "object_missing",
        Error::TooLarge { .. } => "too_large",
        Error::Failed { .. } => "failed",
        Error::TimedOut { .. } => "timed_out",
        Error::Interrupted { .. } => "interrupted",
        Error::OutputLimit { .. } => "output_limit",
        Error::Unreadable { .. } => "unreadable",
        Error::Unavailable(_) => "unavailable",
    }
}

#[test]
fn a_program_can_give_every_case_a_code_without_a_wildcard() {
    let refused = Rev::new("");
    assert_eq!(refused.as_ref().map_err(code).err(), Some("rev_invalid"));
}
