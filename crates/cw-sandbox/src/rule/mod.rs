//! Path rules: the glob grammar, an ordered rule list, and expansion against the filesystem.
//!
//! A rule is an absolute path glob. In a [`List`] a rule may be negated
//! with a leading `!`, and the last rule that matches a path decides it.

mod expand;
mod glob;
mod list;

pub(crate) use expand::expand_beneath;
pub use expand::{Match, Matches, Target, expand, expand_each};
pub use glob::Glob;
pub use list::List;
