//! Short summaries, checked.

use clap::Command;

use super::group::summary;

/// The longest a one-line summary may be, in characters, so a grouped root
/// help keeps one line per command on an 80-column terminal.
pub const SUMMARY_LIMIT: usize = 70;

/// What is wrong with the summaries of `cmd`'s subcommands, at every depth:
/// one line for each whose summary (the first line of its `about`) is blank
/// (empty or only whitespace) or longer than `limit` characters, with its path,
/// its length and its summary. `cmd` itself is not checked.
///
/// A subcommand named `help` is skipped, whoever declared it: the check
/// knows a command by its name only, so it cannot tell clap's generated
/// `help` from one the program declared itself. A program that declares its
/// own `help` (with clap's disabled) checks that summary itself. The
/// subcommands under a `help` are still checked.
///
/// A program's test calls it on its assembled parser:
///
/// ```
/// use clap::Command;
///
/// let cli = Command::new("notes")
///     .subcommand(Command::new("add").about("Add a note"))
///     .subcommand(Command::new("list").about("List the notes, newest first"));
/// let faults = cw_cli::help::summary_faults(&cli, cw_cli::help::SUMMARY_LIMIT);
/// assert!(faults.is_empty(), "{faults:?}");
/// ```
#[must_use]
pub fn summary_faults(cmd: &Command, limit: usize) -> Vec<String> {
    let mut faults = Vec::new();
    walk(cmd, cmd.get_name(), limit, &mut faults);
    faults
}

fn walk(cmd: &Command, path: &str, limit: usize, faults: &mut Vec<String>) {
    for sub in cmd.get_subcommands() {
        let name = sub.get_name();
        let path = format!("{path} {name}");
        if name != "help" {
            let summary = summary(sub);
            let len = summary.chars().count();
            if summary.trim().is_empty() || len > limit {
                faults.push(format!("`{path}` ({len}): {summary:?}"));
            }
        }
        walk(sub, &path, limit, faults);
    }
}
