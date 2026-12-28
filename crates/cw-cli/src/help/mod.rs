//! The root help, grouped, and the checks a program's test calls.
//!
//! - [`grouped`] replaces clap's flat command list on the root help with the
//!   program's commands under headings, each with its one-line summary
//!   (the command's `about`), and keeps clap's usage, options and footer.
//! - [`summary_faults`] is what a program's own test calls on its assembled
//!   command tree: it reports each subcommand, at every depth, whose summary
//!   (the first line of its `about`) is blank or over the limit. It does not
//!   check the root, and it skips a subcommand named `help` but not the
//!   subcommands under it.
//! - [`option_faults`], [`group_faults`] and [`setup_faults`] read a page as
//!   the program prints it and return what is wrong with its options, its
//!   lists of commands and the setup commands every program shares.

mod group;
mod page;
mod summary;

pub use group::{Group, grouped};
pub use page::{GROUP_LIMIT, OPTION_WIDTH, group_faults, option_faults, setup_faults};
pub use summary::{SUMMARY_LIMIT, summary_faults};
