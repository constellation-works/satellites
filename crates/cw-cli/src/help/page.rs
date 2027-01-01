//! Checks of a help page as the program prints it.
//!
//! Each reads the page's text, so it holds whatever rendered the page, and
//! returns what is wrong in words, for a test to print.

use clap::Command;
use unicode_width::UnicodeWidthStr;

/// The widest a line of an option or an argument may be, in columns.
pub const OPTION_WIDTH: usize = 100;

/// The most commands a page lists flat, and one heading holds.
pub const GROUP_LIMIT: usize = 7;

/// A heading of a page and the `(command, summary)` rows under it.
type Section<'a> = (&'a str, Vec<(&'a str, &'a str)>);

/// What is wrong with the options and arguments of a printed help `page`;
/// empty when nothing is.
///
/// Each must be one line of at most [`OPTION_WIDTH`] columns that holds its
/// text, one default at most, and no list of values that the words already
/// gave. One word that is also a value is taken for prose; two are a list.
///
/// Read are the lines under `Arguments:` and under each heading that ends in
/// `options:`, whatever its case. Print the page to a pipe: a terminal's width
/// may wrap it.
///
/// ```
/// let page = "Usage: notes add [OPTIONS]\n\nOptions:\n      --tag <TAG>  Label the note\n";
/// assert!(cw_cli::help::option_faults(page).is_empty());
///
/// let page = "Usage: notes add\n\nOptions:\n      --tag <TAG>\n          Label the note\n";
/// assert_eq!(cw_cli::help::option_faults(page).len(), 1);
/// ```
#[must_use]
pub fn option_faults(page: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let mut in_rows = false;
    let mut has_text = false;
    for line in page.lines() {
        if !line.starts_with(' ') {
            if !line.is_empty() {
                in_rows = line.strip_suffix(':').is_some_and(is_option_heading);
            }
            continue;
        }
        if !in_rows {
            continue;
        }
        let row = line.trim_start();
        if !row.starts_with(['-', '<', '[']) || is_metadata(row) {
            // The rest of a row without text is that row's one fault.
            if has_text {
                faults.push(format!("the text goes on below its line: {row}"));
            }
            continue;
        }
        let width = line.width();
        if width > OPTION_WIDTH {
            faults.push(format!("{width} columns: {row}"));
        }
        let text = row.split_once("  ").map(|(_, text)| text.trim_start());
        has_text = text.is_some();
        match text {
            Some(text) => faults.extend(repeated(text).map(|fact| format!("{fact}: {row}"))),
            None => faults.push(format!("no text on its line: {row}")),
        }
    }
    faults
}

/// Whether an indented line under options or arguments is clap bracketed
/// metadata rather than a new row.
fn is_metadata(row: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "[default",
        "[possible values:",
        "[env:",
        "[alias:",
        "[aliases:",
        "[short alias:",
        "[short aliases:",
    ];
    PREFIXES.iter().any(|prefix| row.starts_with(prefix))
}

/// The default or the values that a row's `text` gives twice.
fn repeated(text: &str) -> Option<&'static str> {
    if text.matches("[default:").count() > 1 {
        return Some("two defaults");
    }
    let (words, rest) = text.split_once("[possible values: ")?;
    let words = words.split("[default:").next().unwrap_or(words);
    let spoken: Vec<&str> = words
        .split(|ch: char| !(ch.is_alphanumeric() || matches!(ch, '-' | '_')))
        .collect();
    let (values, _) = rest.split_once(']')?;
    let twice = values
        .split(", ")
        .filter(|value| spoken.contains(value))
        .count();
    (twice > 1).then_some("the values twice")
}

/// What is wrong with the lists of commands on the printed help `page` of
/// `cmd`; empty when nothing is.
///
/// Up to [`GROUP_LIMIT`] commands stand flat under `Commands:`. More stand
/// under headings of at most that many each, except `Setup`, whose commands
/// are given. Every visible subcommand is listed once. `help` does not count.
///
/// ```
/// use clap::Command;
///
/// let cmd = Command::new("notes").subcommand(Command::new("add").about("Add a note"));
/// let page = "Usage: notes <COMMAND>\n\nCommands:\n  add  Add a note\n";
/// assert!(cw_cli::help::group_faults(&cmd, page).is_empty());
///
/// let page = "Usage: notes <COMMAND>\n\nNotes:\n  add  Add a note\n";
/// assert_eq!(cw_cli::help::group_faults(&cmd, page).len(), 1);
/// ```
#[must_use]
pub fn group_faults(cmd: &Command, page: &str) -> Vec<String> {
    let mut faults = Vec::new();
    let names: Vec<&str> = cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set())
        .map(Command::get_name)
        .filter(|name| *name != "help")
        .collect();
    let sections = sections(page);
    let flat = names.len() <= GROUP_LIMIT;
    for (heading, rows) in &sections {
        if flat != (*heading == "Commands") {
            faults.push(format!(
                "{} commands under `{heading}:`; up to {GROUP_LIMIT} stay flat, more need groups",
                names.len()
            ));
        }
        let count = rows.iter().filter(|(name, _)| *name != "help").count();
        if count > GROUP_LIMIT && !matches!(*heading, "Commands" | "Setup") {
            faults.push(format!("{count} commands under `{heading}:`"));
        }
    }
    let listed: Vec<&str> = sections
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(name, _)| *name))
        .filter(|name| *name != "help")
        .collect();
    for name in &names {
        if listed.iter().filter(|row| *row == name).count() != 1 {
            faults.push(format!("`{name}` is not listed once"));
        }
    }
    for row in listed {
        if !names.contains(&row) {
            faults.push(format!("`{row}` is listed and is no visible command"));
        }
    }
    faults
}

/// What is wrong with the shared setup commands on the printed root `page` of
/// the program that writes its name as `tool`; empty when nothing is.
///
/// Those the page lists come first, in this order: `init`, `update`,
/// `config`, then the program's `own` setup commands, `completions` and
/// `help`. A grouped page has them, and only them, under `Setup:`. Each has
/// the summary every program gives it.
///
/// ```
/// let page = "\
/// Usage: notes <COMMAND>
///
/// Commands:
///   init    Set up Notes: its data directory
///   status  Show the data directory
///   add     Add a note
/// ";
/// assert!(cw_cli::help::setup_faults(page, "Notes", &["status"]).is_empty());
/// assert_eq!(cw_cli::help::setup_faults(page, "Tasks", &["status"]).len(), 1);
/// ```
#[must_use]
pub fn setup_faults(page: &str, tool: &str, own: &[&str]) -> Vec<String> {
    let sections = sections(page);
    let Some((heading, rows)) = sections.first() else {
        return vec![String::from("the page lists no command")];
    };
    let mut faults = Vec::new();
    let listed: Vec<&str> = sections
        .iter()
        .flat_map(|(_, rows)| rows.iter().map(|(name, _)| *name))
        .collect();
    let expected: Vec<&str> = ["init", "update", "config"]
        .iter()
        .chain(own)
        .chain(&["completions", "help"])
        .copied()
        .filter(|name| listed.contains(name))
        .collect();
    let first: Vec<&str> = rows.iter().map(|(name, _)| *name).collect();
    let in_order = match *heading {
        "Commands" => first.starts_with(&expected),
        "Setup" => first == expected,
        _ => expected.is_empty(),
    };
    if !in_order {
        faults.push(format!(
            "`{heading}:` begins with {first:?}, not with {expected:?}"
        ));
    }
    for (name, summary) in sections.iter().flat_map(|(_, rows)| rows) {
        let shared = match *name {
            "init" => summary
                .strip_prefix(&format!("Set up {tool}: "))
                .is_some_and(|rest| !rest.is_empty()),
            "update" => {
                *summary == format!("Install a {tool} release and bring its files up to date")
            }
            "config" => *summary == format!("Show or update {tool} configuration"),
            "completions" => *summary == "Print shell completions",
            "help" => *summary == "Print this message or the help of the given subcommand(s)",
            _ => true,
        };
        if !shared {
            faults.push(format!("`{name}` reads {summary:?}"));
        }
    }
    faults
}

/// The page's lists of commands: what stands between the usage block and the
/// arguments or options.
fn sections(page: &str) -> Vec<Section<'_>> {
    let mut sections: Vec<Section<'_>> = Vec::new();
    for line in page
        .lines()
        .skip_while(|line| !line.starts_with("Usage:"))
        .skip(1)
    {
        if let Some(row) = line.strip_prefix("  ") {
            if let Some((_, rows)) = sections.last_mut() {
                let (name, summary) = row.split_once("  ").unwrap_or((row, ""));
                rows.push((name, summary.trim()));
            }
        } else if let Some(heading) = line.strip_suffix(':') {
            if is_option_heading(heading) {
                break;
            }
            sections.push((heading, Vec::new()));
        }
    }
    sections
}

/// Whether a section heading introduces arguments or options rather than
/// commands.
fn is_option_heading(heading: &str) -> bool {
    heading == "Arguments" || heading.to_lowercase().ends_with("options")
}
