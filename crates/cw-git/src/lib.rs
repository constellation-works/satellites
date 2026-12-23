//! Bounded Git calls for one repository and typed reads of its objects.
//!
//! Pass a resolved root and either a sealed search path or the operator's
//! captured environment. Build an invocation with [`Call`] and run it with
//! [`Git::run`], or use the typed reads on [`Git`]. Supervised runs are
//! supported on Linux and macOS.

mod call;
mod error;
mod object;
mod profile;
#[cfg(test)]
mod property;
mod run;
#[cfg(feature = "test-support")]
pub mod test_support;

pub use call::{Call, Rev};
pub use error::{Error, ObjectId};
pub use object::{Entry, EntryKind};
pub use run::{Git, Reply};
