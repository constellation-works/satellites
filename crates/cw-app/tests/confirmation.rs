//! Confirm through actual child process stdin with a real PTY or a pipe.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "tests attach a PTY or pipe to an isolated helper process"
)]
#![expect(
    clippy::disallowed_types,
    reason = "the harness keeps the PTY master open while the test child reads"
)]

use cw_app::{ConfirmationError, read_terminal_confirmation};
use rustix::fs::{Mode, OFlags, open};
use rustix::io::{FdFlags, fcntl_setfd};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, OptionalActions, SpecialCodeIndex, tcgetattr, tcsetattr};
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const EXPECTED: &str = "revision-314";

const TEST_CASE: &str = "CW_APP_CONFIRM_CASE";

const CHILD_WAIT: Duration = Duration::from_secs(10);

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Reaped(Child);

impl Reaped {
    fn check(&mut self, case: &str) -> TestResult {
        let deadline = Instant::now() + CHILD_WAIT;
        while Instant::now() < deadline {
            if let Some(status) = self.0.try_wait()? {
                let mut output = String::new();
                if let Some(stdout) = self.0.stdout.take() {
                    stdout.take(4096).read_to_string(&mut output)?;
                }
                assert!(status.success(), "{case}: {status}\n{output}");
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(format!("{case}: confirmation child did not exit").into())
    }
}

impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn terminal_input_and_consumption_use_exact_text() -> TestResult {
    let full = "z".repeat(256) + "\n";
    let too_long = "z".repeat(257) + "\n";
    let overlong_tail = "z".repeat(258) + EXPECTED + "\nwrong\n" + EXPECTED + "\n";
    for (case, input) in [
        ("match", "revision-314\n"),
        ("other_binding", "revision-314\n"),
        ("max_length", full.as_str()),
        ("over_limit", too_long.as_str()),
        ("overlong_tail", overlong_tail.as_str()),
        ("invalid_expected", ""),
        ("wrong", "revision-315\n"),
        ("wrong", "revision-314 \n"),
        ("eof", "\x04"),
        ("eof", "revision-314\x04\x04"),
    ] {
        check_terminal(case, input.as_bytes())?;
    }
    Ok(())
}

#[test]
fn piped_exact_text_cannot_confirm() -> TestResult {
    let (reader, mut writer) = std::io::pipe()?;
    writeln!(writer, "{EXPECTED}")?;
    drop(writer);
    spawn("pipe", Stdio::from(reader))?.check("pipe")
}

#[test]
#[ignore = "run as a child with fixture stdin"]
fn confirmation_worker() -> TestResult {
    let case = std::env::var(TEST_CASE)?;
    match case.as_str() {
        "match" => read_terminal_confirmation(EXPECTED)?.consume(EXPECTED)?,
        "other_binding" => assert!(matches!(
            read_terminal_confirmation(EXPECTED)?.consume("revision-315"),
            Err(ConfirmationError::Mismatch)
        )),
        "max_length" => {
            let expected = "z".repeat(256);
            read_terminal_confirmation(&expected)?.consume(&expected)?;
        }
        "over_limit" => assert!(matches!(
            read_terminal_confirmation(EXPECTED),
            Err(ConfirmationError::TooLong)
        )),
        "overlong_tail" => {
            assert!(matches!(
                read_terminal_confirmation(EXPECTED),
                Err(ConfirmationError::TooLong)
            ));
            assert!(matches!(
                read_terminal_confirmation(EXPECTED),
                Err(ConfirmationError::Mismatch)
            ));
            read_terminal_confirmation(EXPECTED)?.consume(EXPECTED)?;
        }
        "invalid_expected" => {
            for invalid in ["", "revision\n314", "revision\r314", &"z".repeat(257)] {
                assert!(matches!(
                    read_terminal_confirmation(invalid),
                    Err(ConfirmationError::InvalidExpected)
                ));
            }
        }
        "wrong" => assert!(matches!(
            read_terminal_confirmation(EXPECTED),
            Err(ConfirmationError::Mismatch)
        )),
        "eof" => assert!(matches!(
            read_terminal_confirmation(EXPECTED),
            Err(ConfirmationError::EndOfInput)
        )),
        "pipe" => assert!(matches!(
            read_terminal_confirmation(EXPECTED),
            Err(ConfirmationError::NotTerminal)
        )),
        _ => return Err(format!("unknown test case {case}").into()),
    }
    Ok(())
}

fn check_terminal(case: &str, input: &[u8]) -> TestResult {
    let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY)?;
    fcntl_setfd(&master, FdFlags::CLOEXEC)?;
    grantpt(&master)?;
    unlockpt(&master)?;
    let name = ptsname(&master, Vec::new())?;
    let slave = open(
        name.as_c_str(),
        OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;

    let mut settings = tcgetattr(&slave)?;
    settings.local_modes.insert(LocalModes::ICANON);
    settings.local_modes.remove(LocalModes::ECHO);
    settings.special_codes[SpecialCodeIndex::VEOF] = 4;
    tcsetattr(&slave, OptionalActions::Now, &settings)?;
    let mut master = File::from(master);
    master.write_all(input)?;

    let mut child = spawn(case, Stdio::from(slave))?;
    child.check(case)
}

fn spawn(case: &str, stdin: Stdio) -> Result<Reaped, Box<dyn std::error::Error>> {
    Ok(Reaped(
        Command::new(std::env::current_exe()?)
            .env_clear()
            .env(TEST_CASE, case)
            .args(["confirmation_worker", "--exact", "--ignored"])
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    ))
}
