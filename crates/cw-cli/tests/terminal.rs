//! The terminal decision, from a constructed environment snapshot.

#![expect(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "one test starts this binary again with piped streams and reads what it detects"
)]

use cw_app::Env;
use cw_cli::{Format, Mode, Probe, Terminal};
use std::process::{Command, Stdio};

/// Set on a child this file starts: it prints what it detects.
const CHILD_ENV: &str = "CW_CLI_PROBE_CHILD";

/// Every stream on a terminal of the usual width.
fn tty() -> Probe {
    Probe::terminal(Some(80))
}

fn decide(vars: &[(&str, &str)], probe: Probe, requested: Option<Format>) -> Terminal {
    Terminal::decide(
        &Env::from_vars(vars.iter().copied()),
        "notes",
        probe,
        requested,
    )
}

#[test]
fn a_terminal_is_coloured() {
    assert!(decide(&[("TERM", "xterm-256color")], tty(), None).color());
}

#[test]
fn colour_is_off_when_stdout_is_not_a_terminal() {
    let terminal = decide(
        &[("TERM", "xterm"), ("CLICOLOR_FORCE", "1")],
        Probe::piped(),
        None,
    );
    assert!(!terminal.color());
    assert!(!terminal.stderr_color());
}

#[test]
fn colour_is_off_for_a_dumb_terminal() {
    assert!(!decide(&[("TERM", "dumb")], tty(), None).color());
}

#[test]
fn colour_is_off_when_no_color_is_non_empty() {
    assert!(!decide(&[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")], tty(), None).color());
    assert!(decide(&[("NO_COLOR", "")], tty(), None).color());
}

#[test]
fn a_non_empty_clicolor_force_colours_a_terminal() {
    assert!(decide(&[("TERM", "dumb"), ("CLICOLOR_FORCE", "1")], tty(), None).color());
    assert!(!decide(&[("TERM", "dumb"), ("CLICOLOR_FORCE", "")], tty(), None).color());
}

#[test]
fn the_format_comes_from_the_flag_then_the_variable() {
    let vars = [("NOTES_FORMAT", "json")];
    assert_eq!(
        decide(&vars, tty(), Some(Format::Table)).mode(),
        Mode::Table
    );
    assert_eq!(decide(&vars, tty(), None).mode(), Mode::Json);
    assert_eq!(
        decide(&[("NOTES_FORMAT", "TABLE")], Probe::piped(), None).mode(),
        Mode::Table
    );
}

#[test]
fn auto_is_a_table_on_a_terminal_and_plain_lines_otherwise() {
    assert_eq!(decide(&[], tty(), None).mode(), Mode::Table);
    assert_eq!(
        decide(&[], Probe::piped(), Some(Format::Auto)).mode(),
        Mode::Plain
    );
    // An unrecognised value falls back to auto rather than failing.
    assert_eq!(
        decide(&[("NOTES_FORMAT", "yaml")], Probe::piped(), None).mode(),
        Mode::Plain
    );
}

#[test]
fn the_width_is_known_only_on_a_terminal() {
    assert_eq!(
        decide(&[("COLUMNS", "100")], tty(), None).width(),
        Some(100)
    );
    assert_eq!(decide(&[], tty(), None).width(), Some(80));
    assert_eq!(
        decide(&[("COLUMNS", "100")], Probe::piped(), None).width(),
        None
    );
    // An unusable override falls back to the measured width.
    assert_eq!(decide(&[("COLUMNS", "0")], tty(), None).width(), Some(80));
}

#[test]
fn a_question_can_be_asked_when_stdin_and_stderr_are_terminals() {
    for streams in 0..8_u8 {
        let mut probe = Probe::piped();
        probe.stdin = streams & 1 != 0;
        probe.stdout = streams & 2 != 0;
        probe.stderr = streams & 4 != 0;
        assert_eq!(
            probe.can_ask(),
            matches!(streams, 0b101 | 0b111),
            "{probe:?}"
        );
    }
}

#[test]
fn a_process_with_piped_streams_detects_no_terminal() -> std::io::Result<()> {
    if std::env::var_os(CHILD_ENV).is_some() {
        println!("{:?}", Probe::detect());
        return Ok(());
    }
    let child = Command::new(std::env::current_exe()?)
        .args([
            "a_process_with_piped_streams_detects_no_terminal",
            "--exact",
            "--nocapture",
        ])
        .env(CHILD_ENV, "1")
        .stdin(Stdio::piped())
        .output()?;
    let printed = String::from_utf8_lossy(&child.stdout);
    assert!(
        printed.contains(&format!("{:?}", Probe::piped())),
        "{printed}"
    );
    Ok(())
}
