//! The error as a program that wraps it sees it.

use cw_app::{Env, Error};

/// Every case by name, with no wildcard: this stops compiling when the enum gains a case or becomes
/// `#[non_exhaustive]`, as a program's own code table is meant to.
const fn code(error: &Error) -> &'static str {
    match error {
        Error::NoDataDir { .. } => "no_data_dir",
        Error::Corrupt { .. } => "corrupt",
        Error::NewerFormat { .. } => "newer_format",
        Error::NewerLog { .. } => "newer_log",
        Error::UnknownLog { .. } => "unknown_log",
        Error::Fs(_) => "fs",
        Error::Timestamp(_) => "timestamp",
        Error::Encode(_) => "encode",
        Error::NotItemized => "not_itemized",
        Error::AlreadyAdmitted => "already_admitted",
    }
}

#[test]
fn a_program_can_give_every_case_a_code_without_a_wildcard() {
    let refused = Env::default().app("notes").data_dir(None);
    assert_eq!(refused.as_ref().map_err(code), Err("no_data_dir"));
}
