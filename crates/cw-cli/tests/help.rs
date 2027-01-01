//! Grouped root help, and the checks a program's test calls.

/// The example program, so its help pages are checked by `cw-cli`'s own rules.
#[expect(
    dead_code,
    reason = "this test inspects the example's CLI definition, not its main"
)]
#[path = "../examples/note.rs"]
mod note;

use clap::Command;
use cw_cli::Error;
use cw_cli::help::{
    GROUP_LIMIT, Group, OPTION_WIDTH, SUMMARY_LIMIT, group_faults, grouped, option_faults,
    setup_faults, summary_faults,
};

const GROUPS: &[Group<'_>] = &[
    Group {
        heading: "Notes",
        commands: &["add", "list"],
    },
    Group {
        heading: "Maintenance",
        commands: &["doctor"],
    },
];

fn cli() -> Command {
    Command::new("notes")
        .about("Keep short notes")
        .subcommand(Command::new("add").about("Add a note"))
        .subcommand(Command::new("list").about("List the notes, newest first\n\nMore detail."))
        .subcommand(Command::new("doctor").about("Check the store"))
}

/// Every case by name, with no wildcard: this stops compiling when the enum gains a case or becomes
/// `#[non_exhaustive]`, as a program's own code table is meant to.
const fn code(error: &Error) -> &'static str {
    match error {
        Error::Output(_) => "output",
        Error::Encode(_) => "encode",
    }
}

#[test]
fn a_program_can_give_every_case_a_code_without_a_wildcard() {
    let refused = Error::Output(std::io::Error::other("the disk is full"));
    assert_eq!(code(&refused), "output");
}

#[test]
fn the_root_help_lists_commands_under_headings() {
    let help = grouped(cli(), GROUPS, None).render_help().to_string();
    assert!(
        help.contains(
            "Notes:\n  add     Add a note\n  list    List the notes, newest first\n\n\
             Maintenance:\n  doctor  Check the store\n"
        ),
        "{help}"
    );
    assert!(!help.contains("Commands:"), "{help}");
    assert!(help.contains("Usage: notes"), "{help}");
    assert!(help.contains("Options:"), "{help}");
}

#[test]
fn the_check_names_a_summary_that_is_empty_or_over_the_limit() {
    assert_eq!(summary_faults(&cli(), SUMMARY_LIMIT), Vec::<String>::new());
    let long = "x".repeat(SUMMARY_LIMIT + 1);
    let cli = cli().subcommand(Command::new("sync").subcommand(Command::new("push").about(long)));
    let faults = summary_faults(&cli, SUMMARY_LIMIT);
    // `sync` has no summary; `sync push` has one over the limit.
    assert_eq!(faults.len(), 2, "{faults:?}");
    assert!(faults[0].starts_with("`notes sync` (0)"), "{faults:?}");
    assert!(
        faults[1].starts_with("`notes sync push` (71)"),
        "{faults:?}"
    );
}

#[test]
fn a_summary_at_the_limit_can_wrap_to_its_own_line_at_width_80() {
    let summary = "x".repeat(SUMMARY_LIMIT);
    let cli = Command::new("notes").subcommand(Command::new("long-command").about(&summary));
    assert_eq!(summary_faults(&cli, SUMMARY_LIMIT), Vec::<String>::new());
    // `long-command` is 12 columns wide, so at width 80 grouped help leaves
    // 80 - 2 - 12 - 2 = 64 display columns beside the name. The 70-column
    // single word does not fit there, so it goes under the name instead,
    // even though it passes the 70-character check.
    let groups = [Group {
        heading: "Work",
        commands: &["long-command"],
    }];
    let help = grouped(cli, &groups, Some(80)).render_help().to_string();
    assert!(
        help.contains(&format!("  long-command\n    {summary}\n")),
        "{help}"
    );
}

#[test]
fn the_summary_check_leaves_the_root_and_names_a_blank_first_line() {
    let long = "x".repeat(SUMMARY_LIMIT + 1);
    let cli = Command::new("notes")
        .about(long)
        .subcommand(Command::new("add").about("   \nAdd a note"));
    // The root is over the limit and unreported; `add` has text only below its
    // blank first line.
    assert_eq!(
        summary_faults(&cli, SUMMARY_LIMIT),
        vec![String::from("`notes add` (3): \"   \"")]
    );
}

#[test]
fn a_declared_help_command_is_skipped_but_its_children_are_checked() {
    let long = "x".repeat(SUMMARY_LIMIT + 1);
    let cli = Command::new("notes")
        .disable_help_subcommand(true)
        .subcommand(
            Command::new("help")
                .about(long)
                .subcommand(Command::new("topic")),
        );
    let faults = summary_faults(&cli, SUMMARY_LIMIT);
    // `help` itself is skipped even though its summary is over the limit;
    // its child `topic` has no summary and is still reported.
    assert_eq!(faults.len(), 1, "{faults:?}");
    assert!(
        faults[0].starts_with("`notes help topic` (0)"),
        "{faults:?}"
    );
}

/// How many faults the check finds in `rows` under `heading`.
fn faults_under(heading: &str, rows: &str) -> usize {
    option_faults(&format!("Usage: x\n\n{heading}:\n{rows}\n")).len()
}

#[test]
fn a_clean_option_or_argument_has_no_fault() {
    for (heading, rows) in [
        ("Options", "      --size <N>  How many [default: 20]"),
        (
            "Global options",
            "      --json  Print JSON [default: false]",
        ),
        ("Arguments", "  <ID>    The note's id\n  [NAME]  Its name"),
        (
            "Options",
            "      --level <L>  Weight [default: low] [possible values: low, high]",
        ),
        // One shared word is prose, not the list again.
        (
            "Options",
            "      --only <K>  Only all tasks [possible values: all, open]",
        ),
        // Below the lists a line may begin with a flag.
        ("Examples", "  --size <N>"),
    ] {
        assert_eq!(faults_under(heading, rows), 0, "{rows}");
    }
}

#[test]
fn the_option_check_finds_each_fault() {
    let wide = |columns: usize| {
        let row = String::from("  <N>  ");
        let rest = "x".repeat(columns - row.len());
        row + &rest
    };
    for heading in ["Options", "Global options", "Arguments"] {
        assert_eq!(faults_under(heading, &wide(OPTION_WIDTH)), 0, "{heading}");
        assert_eq!(
            faults_under(heading, &wide(OPTION_WIDTH + 1)),
            1,
            "{heading}"
        );
    }
    for rows in [
        "      --size <N>",
        "      --size <N>\n          How many\n          [default: 2]",
        "      --size <N>\n          How many\n          [possible values: 1, 2]",
        "      --size <N>\n          How many\n          [env: SIZE=2]",
        "      --size <N>\n          How many\n          [alias: --sz]",
        "      --size <N>\n          How many\n          [aliases: --sz, --num]",
        "      --size <N>\n          How many\n          [short alias: -z]",
        "      --size <N>\n          How many\n          [short aliases: -z, -n]",
        "      --size <N>  How many\n                  of them",
        "  -s  How many [default: 1] [default: 2]",
        "      --level <L>  low or high [possible values: low, high]",
    ] {
        assert_eq!(faults_under("Options", rows), 1, "{rows}");
    }
    for metadata in [
        "[default: 2]",
        "[possible values: 1, 2]",
        "[env: SIZE=2]",
        "[alias: --sz]",
        "[aliases: --sz, --num]",
        "[short alias: -z]",
        "[short aliases: -z, -n]",
    ] {
        let rows = format!(
            "      --size <N>  How many\n                  {metadata}\n                  of them"
        );
        let faults = option_faults(&format!("Usage: x\n\nOptions:\n{rows}\n"));
        assert_eq!(
            faults,
            vec![
                format!("the text goes on below its line: {metadata}"),
                String::from("the text goes on below its line: of them"),
            ],
            "{rows}"
        );
    }
}

#[test]
fn the_option_check_measures_rows_in_display_columns() {
    // The prefix `  <N>  ` is 7 columns. A wide ideograph takes two columns
    // per scalar; an `e` with a combining acute takes one column for two
    // scalars, so both rows below sit on either side of the scalar count.
    let prefix = "  <N>  ";
    let wide_at_limit = format!("{prefix}{}x", "世".repeat(46));
    let wide_over_limit = format!("{prefix}{}", "世".repeat(47));
    let combining_at_limit = format!("{prefix}{}", "e\u{301}".repeat(93));
    let combining_over_limit = format!("{prefix}{}", "e\u{301}".repeat(94));
    assert!(wide_over_limit.chars().count() <= OPTION_WIDTH);
    assert!(combining_at_limit.chars().count() > OPTION_WIDTH);

    assert_eq!(
        faults_under("Options", &wide_at_limit),
        0,
        "{wide_at_limit}"
    );
    assert_eq!(
        faults_under("Options", &combining_at_limit),
        0,
        "{combining_at_limit}"
    );
    for row in [&wide_over_limit, &combining_over_limit] {
        let faults = option_faults(&format!("Usage: x\n\nOptions:\n{row}\n"));
        assert_eq!(faults.len(), 1, "{row}");
        assert!(
            faults[0].starts_with(&format!("{} columns: ", OPTION_WIDTH + 1)),
            "{faults:?}"
        );
    }
}

/// A command with `names` as subcommands, a hidden one and `help`.
fn command(names: &[String]) -> Command {
    Command::new("x")
        .subcommands(names.iter().cloned().map(Command::new))
        .subcommand(Command::new("secret").hide(true))
        .subcommand(Command::new("help"))
}

/// A page that lists `groups`, each a heading and its commands.
fn listing(groups: &[(&str, &[String])]) -> String {
    let mut page = String::from("Usage: x <COMMAND>\n\n");
    for (heading, commands) in groups {
        page.push_str(heading);
        page.push_str(":\n");
        for command in *commands {
            page.push_str("  ");
            page.push_str(command);
            page.push_str("  Do it\n");
        }
        page.push('\n');
    }
    page + "  help  Print this message\n\nOptions:\n  -h, --help  Print help\n"
}

#[test]
fn the_group_check_finds_each_fault() {
    let names: Vec<String> = (0..GROUP_LIMIT + 2)
        .map(|index| format!("c{index}"))
        .collect();
    let (few, many) = (&names[..GROUP_LIMIT], &names[..=GROUP_LIMIT]);
    let clean = |groups: &[(&str, &[String])], commands: &[String]| {
        group_faults(&command(commands), &listing(groups)).is_empty()
    };

    assert!(clean(&[("Commands", few)], few));
    assert!(clean(&[("Setup", &many[..1]), ("Work", &many[1..])], many));
    // `Setup` may hold more than the limit.
    assert!(clean(
        &[("Setup", many), ("Work", &names[many.len()..])],
        &names
    ));

    assert!(!clean(&[("Work", few)], few), "groups for a short list");
    assert!(!clean(&[("Commands", many)], many), "a long flat list");
    assert!(
        !clean(&[("Work", many), ("Setup", &names[many.len()..])], &names),
        "a long group"
    );
    assert!(!clean(&[("Commands", &few[1..])], few), "one left out");
    assert!(
        !clean(&[("Commands", few), ("Commands", &few[..1])], few),
        "one listed twice"
    );
    assert!(!clean(&[("Commands", few)], &few[1..]), "one too many");
}

#[test]
fn the_setup_check_finds_each_fault() {
    const HELP: &str = "  help  Print this message or the help of the given subcommand(s)\n";
    let faults = |list: &str| setup_faults(&format!("Usage: x\n\n{list}"), "Notes", &["status"]);

    for clean in [
        format!(
            "Setup:\n  init  Set up Notes: its directory\n  update  Install a Notes release and \
             bring its files up to date\n  config  Show or update Notes configuration\n  status  \
             Show it\n  completions  Print shell completions\n{HELP}\nWork:\n  item  Add items\n"
        ),
        format!("Commands:\n  status  Show it\n{HELP}  item  Add items\n"),
    ] {
        assert_eq!(faults(&clean), Vec::<String>::new());
    }

    for (wrong, why) in [
        (String::new(), "no command"),
        (
            format!("Commands:\n  item  Add items\n  status  Show it\n{HELP}"),
            "setup is not first",
        ),
        (
            format!("Work:\n  item  Add items\n\nSetup:\n  status  Show it\n{HELP}"),
            "another group is first",
        ),
        (
            format!("Setup:\n  status  Show it\n  item  Add items\n{HELP}"),
            "a stranger in the group",
        ),
        (
            format!("Commands:\n  init  Create the directory\n{HELP}"),
            "init in its own words",
        ),
        (
            format!("Commands:\n  init  Set up Notes: \n{HELP}"),
            "init says nothing",
        ),
        (
            format!("Commands:\n  completions  Completions\n{HELP}"),
            "completions in its own words",
        ),
    ] {
        assert_eq!(faults(&wrong).len(), 1, "{why}: {:?}", faults(&wrong));
    }
}

#[test]
fn multi_line_usage_and_global_options_are_ignored() {
    let page = "\
Usage:
  x [OPTIONS] <COMMAND>
  x help [COMMAND]

Commands:
  init    Set up Notes: its directory
  status  Show it
  help    Print this message or the help of the given subcommand(s)

Global options:
  -h, --help  Print help
";
    let cmd = command(&[String::from("init"), String::from("status")]);
    assert_eq!(group_faults(&cmd, page), Vec::<String>::new());
    assert_eq!(
        setup_faults(page, "Notes", &["status"]),
        Vec::<String>::new()
    );
}

#[test]
fn mixed_case_options_heading_stops_command_sections() {
    let page = "\
Usage: x <COMMAND>

Commands:
  help  Print this message or the help of the given subcommand(s)
  add   Add a note

Output OPTIONS:
      --json  Print JSON
";
    let cmd = command(&[String::from("add")]);
    assert_eq!(group_faults(&cmd, page), Vec::<String>::new());
    assert_eq!(setup_faults(page, "Notes", &[]), Vec::<String>::new());
}

#[test]
fn grouped_help_omits_trailing_spaces_and_extra_trailing_blank_line() {
    let groups = [
        Group {
            heading: "Notes",
            commands: &["add", "blank"],
        },
        Group {
            heading: "Maintenance",
            commands: &["doctor"],
        },
    ];
    let cmd = Command::new("notes")
        .disable_help_flag(true)
        .disable_help_subcommand(true)
        .subcommand(Command::new("add"))
        .subcommand(Command::new("blank").about("   "))
        .subcommand(Command::new("doctor").about("Check the store"));
    for width in [None, Some(40)] {
        let help = grouped(cmd.clone(), &groups, width)
            .render_help()
            .to_string();
        assert!(
            help.contains("Notes:\n  add\n  blank\n\nMaintenance:\n  doctor"),
            "{width:?}: {help:?}"
        );
        for line in help.lines() {
            assert_eq!(
                line,
                line.trim_end_matches(' '),
                "{width:?}: trailing space in {line:?}"
            );
        }
        assert!(
            !help.ends_with("\n\n"),
            "{width:?}: extra trailing blank line in {help:?}"
        );
    }
}

#[test]
fn setup_check_accepts_grouped_page_with_zero_setup_commands() {
    let page = "Usage: x <COMMAND>\n\nNotes:\n  add  Add a note\n";
    assert_eq!(setup_faults(page, "Notes", &[]), Vec::<String>::new());
    assert_eq!(
        setup_faults(page, "Notes", &["status"]),
        Vec::<String>::new()
    );
    let with_setup = "Usage: x <COMMAND>\n\nNotes:\n  add   Add a note\n  \
                      help  Print this message or the help of the given subcommand(s)\n";
    assert_eq!(setup_faults(with_setup, "Notes", &[]).len(), 1);
}

#[test]
fn example_note_help_has_no_option_faults() -> Result<(), Box<dyn std::error::Error>> {
    let mut cmd = note::cli();
    let root_page = cmd.render_help().to_string();
    assert_eq!(
        option_faults(&root_page),
        Vec::<String>::new(),
        "{root_page}"
    );
    let mut sub = cmd
        .find_subcommand_mut("list")
        .ok_or("list subcommand exists")?
        .clone();
    let list_page = sub.render_help().to_string();
    assert_eq!(
        option_faults(&list_page),
        Vec::<String>::new(),
        "{list_page}"
    );
    Ok(())
}
