//! The terminal decision, from a constructed environment snapshot.

#![expect(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "one test starts this binary again with piped streams and reads what it detects"
)]

use cw_app::Env;
use cw_cli::{Format, Mode, Probe, Terminal};
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Maximum time to wait for the piped probe child and its output readers.
const CHILD_WAIT: Duration = Duration::from_secs(10);

/// Maximum bytes retained from each child stream before draining the rest.
const MAX_CAPTURE_BYTES: u64 = 16 * 1024;

/// How often the parent polls `try_wait` while waiting for the child.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// Prefix printed before `Probe::detect()` so harness text cannot match.
const PROBE_MARKER: &str = "CW_CLI_PROBE=";

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Bounded bytes captured from one child stream.
struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

/// A spawned child process killed and reaped on drop if it has not exited.
struct Reaped(Child);

impl Reaped {
    fn wait_until(&mut self, deadline: Instant) -> Result<ExitStatus, String> {
        loop {
            if let Some(status) = self
                .0
                .try_wait()
                .map_err(|error| format!("wait for probe child failed: {error}"))?
            {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                return Err(format!("probe child did not exit within {CHILD_WAIT:?}"));
            }
            std::thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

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

fn capture_stream<Reader>(mut reader: Reader) -> mpsc::Receiver<io::Result<Captured>>
where
    Reader: Read + Send + 'static,
{
    let (sender, receiver) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = sender.send(read_bounded(&mut reader, MAX_CAPTURE_BYTES));
    });
    receiver
}

fn read_bounded<Reader: Read>(reader: &mut Reader, limit: u64) -> io::Result<Captured> {
    let mut bytes = Vec::new();
    reader.take(limit).read_to_end(&mut bytes)?;
    let mut extra = [0_u8; 1];
    let truncated = reader.read(&mut extra)? > 0;
    if truncated {
        io::copy(reader, &mut io::sink())?;
    }
    Ok(Captured { bytes, truncated })
}

fn recv_stream(
    receiver: mpsc::Receiver<io::Result<Captured>>,
    deadline: Instant,
    name: &str,
) -> Result<Captured, Box<dyn std::error::Error>> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    let captured = receiver
        .recv_timeout(remaining)
        .map_err(|error| format!("probe child {name} read did not finish in time: {error}"))??;
    Ok(captured)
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
fn stderr_colour_is_decided_independently_of_stdout() {
    // `tool | less`: stdout is piped while stderr stays on a terminal.
    let mut piped_out = Probe::piped();
    piped_out.stderr = true;
    let terminal = decide(&[("TERM", "xterm-256color")], piped_out, None);
    assert!(!terminal.color());
    assert!(terminal.stderr_color());

    let forced = decide(
        &[("TERM", "dumb"), ("CLICOLOR_FORCE", "1")],
        piped_out,
        None,
    );
    assert!(!forced.color());
    assert!(forced.stderr_color());

    let disabled = decide(
        &[("NO_COLOR", "1"), ("CLICOLOR_FORCE", "1")],
        piped_out,
        None,
    );
    assert!(!disabled.color());
    assert!(!disabled.stderr_color());

    // Inverse: stdout is a terminal while stderr is redirected.
    let mut piped_err = tty();
    piped_err.stderr = false;
    let terminal = decide(&[("TERM", "xterm-256color")], piped_err, None);
    assert!(terminal.color());
    assert!(!terminal.stderr_color());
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
#[ignore = "run as a piped child by a_process_with_piped_streams_detects_no_terminal"]
fn probe_child() {
    println!("\n{PROBE_MARKER}{:?}", Probe::detect());
}

#[test]
fn a_process_with_piped_streams_detects_no_terminal() -> TestResult {
    let mut child = Reaped(
        Command::new(std::env::current_exe()?)
            .args([
                "probe_child",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?,
    );
    drop(child.0.stdin.take());
    let stdout_rx = capture_stream(child.0.stdout.take().ok_or("missing child stdout")?);
    let stderr_rx = capture_stream(child.0.stderr.take().ok_or("missing child stderr")?);
    let deadline = Instant::now() + CHILD_WAIT;
    let status = child.wait_until(deadline)?;
    let stdout = recv_stream(stdout_rx, deadline, "stdout")?;
    let stderr = recv_stream(stderr_rx, deadline, "stderr")?;

    let stdout_text = String::from_utf8_lossy(&stdout.bytes);
    let stderr_text = String::from_utf8_lossy(&stderr.bytes);
    assert!(
        status.success(),
        "probe child exited with {status}\nstdout:\n{stdout_text}\nstderr:\n{stderr_text}"
    );
    assert!(
        !stdout.truncated,
        "probe child stdout exceeded {MAX_CAPTURE_BYTES} bytes"
    );
    let matches: Vec<&str> = stdout_text
        .lines()
        .filter_map(|line| line.strip_prefix(PROBE_MARKER))
        .collect();
    assert_eq!(
        matches,
        vec![format!("{:?}", Probe::piped())],
        "unexpected probe output\nstdout:\n{stdout_text}\nstderr:\n{stderr_text}"
    );
    Ok(())
}
