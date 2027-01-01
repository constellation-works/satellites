//! Completion scripts are generated from the public mounting API.

use clap::{Arg, ArgAction, Command};
use cw_app::Env;
use cw_cli::{Format, Probe, Sink, Terminal, completion};

fn cli() -> Command {
    Command::new("notes")
        .arg(
            Arg::new("verbose")
                .long("verbose")
                .global(true)
                .action(ArgAction::SetTrue),
        )
        .arg(
            Arg::new("private")
                .long("private-flag")
                .hide(true)
                .action(ArgAction::SetTrue),
        )
        .subcommand(
            Command::new("list").about("List notes").arg(
                Arg::new("order")
                    .long("order")
                    .value_parser(["newest", "oldest"]),
            ),
        )
        .subcommand(Command::new("secret").hide(true))
        .subcommand(completion::command())
}

#[test]
fn generates_each_shell_from_the_real_tree() -> Result<(), Box<dyn std::error::Error>> {
    for (command, expect_root_version, expect_list_version) in [
        (
            cli().version("0.6.0").mut_subcommand("list", |child| {
                child.version("1.0.0").disable_version_flag(true).arg(
                    Arg::new("list-version")
                        .long("list-version")
                        .action(ArgAction::Version),
                )
            }),
            true,
            true,
        ),
        (
            cli().mut_subcommand("list", |child| {
                child.version("1.0.0").disable_version_flag(true).arg(
                    Arg::new("list-version")
                        .long("list-version")
                        .action(ArgAction::Version),
                )
            }),
            false,
            true,
        ),
        (cli(), false, false),
        (
            cli().version("0.6.0").disable_version_flag(true),
            false,
            false,
        ),
    ] {
        for shell in ["bash", "zsh", "fish"] {
            let matches = command
                .clone()
                .try_get_matches_from(["notes", "completions", shell])?;
            let terminal = Terminal::decide(
                &Env::from_vars([] as [(&str, &str); 0]),
                "notes",
                Probe::piped(),
                Some(Format::Json),
            );
            let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
            assert!(completion::handle(&matches, &command, &mut sink));
            sink.finish()?;
            let (output, errors) = sink.into_parts();
            let script = String::from_utf8(output)?;
            assert!(!script.is_empty() && script.contains("notes"), "{shell}");
            assert_eq!(completion::script(shell, &command), Some(script.clone()));
            for visible in ["list", "verbose", "newest", "oldest"] {
                assert!(script.contains(visible), "{shell}: missing {visible}");
            }
            assert!(
                !script.contains("secret"),
                "{shell}: hidden command exposed"
            );
            assert!(errors.is_empty());
            assert!(!script.contains("private-flag"), "{shell}");
            assert_eq!(
                script.contains("list-version"),
                expect_list_version,
                "{shell}"
            );
            assert_eq!(
                script.replace("list-version", "").contains("version"),
                expect_root_version,
                "{shell}"
            );
        }
    }
    Ok(())
}

#[test]
fn invalid_shell_is_a_usage_error() {
    let error = cli()
        .try_get_matches_from(["notes", "completions", "unknown"])
        .err();
    assert_eq!(error.map(|error| error.exit_code()), Some(2));
}

#[test]
fn a_shell_without_a_script_has_none() {
    assert_eq!(completion::script("powershell", &cli()), None);
    assert_eq!(completion::script("", &cli()), None);
}
