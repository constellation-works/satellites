//! Static shell completions for a program's own clap command tree.
//!
//! Mount [`command`] on the root command and call [`handle`] after parsing.
//! Pass the same root command used to parse, including its global options.

use clap::{Arg, ArgMatches, Command};
use clap_complete::{generate, shells};
use std::io::Write;

use crate::Sink;

/// The `completions <shell>` subcommand for bash, zsh and fish.
#[must_use]
pub fn command() -> Command {
    Command::new("completions")
        .about("Print shell completions")
        .arg(
            Arg::new("shell")
                .required(true)
                .value_parser(["bash", "zsh", "fish"]),
        )
}

/// Handle a parsed completions subcommand, writing its script to the sink.
///
/// Returns `true` when handled. Pass the root command used for parsing, with
/// this subcommand mounted. `true` does not say that the script was written:
/// a failed write is reported only by [`Sink::finish`], so call it before
/// exiting. A closed stdout is handled like other sink output. The script is
/// emitted verbatim regardless of the sink's output format.
pub fn handle<O: Write, E: Write>(
    matches: &ArgMatches,
    command: &Command,
    sink: &mut Sink<O, E>,
) -> bool {
    let Some(("completions", args)) = matches.subcommand() else {
        return false;
    };
    let Some(shell) = args.get_one::<String>("shell") else {
        return false;
    };
    let Some(script) = script(shell, command) else {
        return false;
    };
    sink.write_bytes(script.as_bytes());
    true
}

/// The completion script of `command` for `shell`, as text: for a program
/// that installs the script itself instead of printing it.
///
/// `shell` is one of the names [`command`](command()) accepts, `bash`, `zsh`
/// or `fish`; any other is `None`. Pass the root command used for parsing.
/// The script is what [`handle`] writes.
#[must_use]
pub fn script(shell: &str, command: &Command) -> Option<String> {
    let mut original = command.clone();
    let name = original
        .get_bin_name()
        .unwrap_or_else(|| original.get_name())
        .to_owned();
    original.build();
    let mut command = visible_tree(&original);
    let mut script = Vec::new();
    match shell {
        "bash" => generate(shells::Bash, &mut command, name, &mut script),
        "zsh" => generate(shells::Zsh, &mut command, name, &mut script),
        "fish" => generate(shells::Fish, &mut command, name, &mut script),
        _ => return None,
    }
    String::from_utf8(script).ok()
}

// clap_complete includes hidden commands, so construct its input from the
// built tree's visible entries. Building first propagates global arguments.
fn visible_tree(command: &Command) -> Command {
    let mut visible = Command::new(command.get_name().to_owned())
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true);
    if let Some(about) = command.get_about() {
        visible = visible.about(about.clone());
    }
    if let Some(version) = command.get_version() {
        visible = visible.version(version.to_owned());
    }
    if let Some(version) = command.get_long_version() {
        visible = visible.long_version(version.to_owned());
    }
    for alias in command.get_visible_aliases() {
        visible = visible.visible_alias(alias.to_owned());
    }
    for arg in command.get_arguments().filter(|arg| !arg.is_hide_set()) {
        visible = visible.arg(arg.clone());
    }
    for child in command
        .get_subcommands()
        .filter(|child| !child.is_hide_set())
    {
        visible = visible.subcommand(visible_tree(child));
    }
    visible
}
