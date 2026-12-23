//! One-use confirmation from the process's terminal input.

#[cfg(test)]
mod tests;

use std::io::{self, BufRead, IsTerminal as _, Read as _};

const MAX_TEXT_BYTES: u16 = 256;

/// A single match of an expected line read from terminal stdin.
///
/// Obtain one with [`read_terminal_confirmation`] and pass it by value. A
/// consumer must check the text it requires with [`Self::consume`]. Terminal
/// input establishes interaction and carries no identity or authority.
///
/// ```compile_fail
/// use cw_app::TerminalConfirmation;
/// let forged = TerminalConfirmation { text: "revision".into() };
/// ```
///
/// ```compile_fail
/// use cw_app::TerminalConfirmation;
/// fn duplicate(proof: TerminalConfirmation) {
///     let _ = proof.clone();
/// }
/// ```
///
/// ```compile_fail
/// use cw_app::TerminalConfirmation;
/// fn deserialize<T: serde::de::DeserializeOwned>() {}
/// deserialize::<TerminalConfirmation>();
/// ```
pub struct TerminalConfirmation {
    text: Box<str>,
}

impl TerminalConfirmation {
    /// Consume the confirmation and check it against `expected`, byte for byte.
    ///
    /// # Errors
    ///
    /// Returns [`ConfirmationError::Mismatch`] when this confirmation was
    /// captured for different text. The confirmation is consumed either way.
    ///
    /// ```compile_fail
    /// use cw_app::TerminalConfirmation;
    /// fn consume_twice(proof: TerminalConfirmation) {
    ///     let _ = proof.consume("revision");
    ///     let _ = proof.consume("revision");
    /// }
    /// ```
    pub fn consume(self, expected: &str) -> Result<(), ConfirmationError> {
        if self.text.as_ref() == expected {
            Ok(())
        } else {
            Err(ConfirmationError::Mismatch)
        }
    }
}

/// Why terminal confirmation could not be collected or consumed.
#[derive(Debug, thiserror::Error)]
pub enum ConfirmationError {
    /// Expected text must be nonempty, single-line, and at most 256 UTF-8 bytes.
    #[error("expected confirmation must be one nonempty line of at most 256 bytes")]
    InvalidExpected,
    /// The process's standard input was not a terminal.
    #[error("confirmation requires terminal stdin")]
    NotTerminal,
    /// The input closed before a complete line was available.
    #[error("terminal input ended before confirmation was entered")]
    EndOfInput,
    /// More than 256 bytes of confirmation text were entered.
    #[error("terminal confirmation exceeds 256 bytes")]
    TooLong,
    /// The entered or previously confirmed text differs from the required text.
    #[error("terminal confirmation does not match the expected text")]
    Mismatch,
    /// The terminal could not be read.
    #[error("cannot read terminal confirmation")]
    Read(#[source] io::Error),
}

/// Read one line from the process's actual terminal stdin and compare its text
/// with `expected` byte for byte. Only the terminating newline is removed.
/// A caller that needs a prompt displays it separately.
/// An overlong line is discarded through its newline before returning.
/// This is written for Linux and macOS terminals: a Windows console's line
/// ending is not removed, so the confirmation is refused there.
///
/// # Errors
///
/// Returns [`ConfirmationError`] for invalid expected text, non-terminal
/// stdin, EOF before a newline, input beyond the limit, a mismatch, or an I/O
/// failure.
pub fn read_terminal_confirmation(
    expected: &str,
) -> Result<TerminalConfirmation, ConfirmationError> {
    let max_bytes = usize::from(MAX_TEXT_BYTES);
    if expected.is_empty() || expected.len() > max_bytes || expected.contains(['\n', '\r']) {
        return Err(ConfirmationError::InvalidExpected);
    }

    let stdin = io::stdin();
    let mut input = stdin.lock();
    if !input.is_terminal() {
        return Err(ConfirmationError::NotTerminal);
    }

    let mut line = Vec::with_capacity(max_bytes + 2);
    (&mut input)
        .take(u64::from(MAX_TEXT_BYTES) + 2)
        .read_until(b'\n', &mut line)
        .map_err(ConfirmationError::Read)?;
    let text = line.strip_suffix(b"\n");
    if text.unwrap_or(&line).len() > max_bytes {
        if text.is_none() {
            discard_line(&mut input).map_err(ConfirmationError::Read)?;
        }
        return Err(ConfirmationError::TooLong);
    }
    let text = text.ok_or(ConfirmationError::EndOfInput)?;
    if text != expected.as_bytes() {
        return Err(ConfirmationError::Mismatch);
    }
    Ok(TerminalConfirmation {
        text: expected.into(),
    })
}

/// Consume `input` through its next line break, or to its end. A read that a
/// signal interrupted is repeated.
fn discard_line(input: &mut impl BufRead) -> io::Result<()> {
    loop {
        let buffer = match input.fill_buf() {
            Ok(buffer) => buffer,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        let end = buffer.iter().position(|&byte| byte == b'\n');
        let consumed = end.map_or(buffer.len(), |index| index + 1);
        input.consume(consumed);
        if end.is_some() || consumed == 0 {
            return Ok(());
        }
    }
}
