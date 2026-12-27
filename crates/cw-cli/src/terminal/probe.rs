//! What the standard streams are attached to.

use std::io::{self, IsTerminal};

/// Which streams are terminals, and the width stdout's terminal reports.
///
/// [`Probe::detect`] asks the running process. A test starts from
/// [`Probe::piped`] or [`Probe::terminal`] and sets a field for a mixed case;
/// a later release may add one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Probe {
    /// Whether stdin is a terminal.
    pub stdin: bool,
    /// Whether stdout is a terminal.
    pub stdout: bool,
    /// Whether stderr is a terminal.
    pub stderr: bool,
    /// The column count stdout's terminal reports, when it reports one.
    pub columns: Option<usize>,
}

impl Probe {
    /// Ask the running process.
    #[must_use]
    pub fn detect() -> Self {
        let stdout = io::stdout().is_terminal();
        Self {
            stdin: io::stdin().is_terminal(),
            stdout,
            stderr: io::stderr().is_terminal(),
            columns: if stdout { terminal_columns() } else { None },
        }
    }

    /// No stream is a terminal and no width is known: the probe of a process
    /// whose input and output are piped.
    #[must_use]
    pub fn piped() -> Self {
        Self::default()
    }

    /// Every stream is a terminal, `columns` wide or of unknown width.
    #[must_use]
    pub fn terminal(columns: Option<usize>) -> Self {
        Self {
            stdin: true,
            stdout: true,
            stderr: true,
            columns,
        }
    }

    /// Whether a question written to stderr reaches a person who can answer it
    /// on stdin: both are terminals. Stdout does not matter, so a command whose
    /// output is piped may still ask.
    ///
    /// It says only that somebody could answer. Whether the command may ask is
    /// the program's to decide: not when a flag already answered, not in
    /// [`Mode::Json`](crate::Mode::Json), and not when an agent holds the
    /// terminal.
    ///
    /// ```
    /// use cw_cli::Probe;
    ///
    /// assert!(Probe::terminal(None).can_ask());
    /// assert!(!Probe::piped().can_ask());
    ///
    /// // `notes list | less`
    /// let mut probe = Probe::terminal(None);
    /// probe.stdout = false;
    /// assert!(probe.can_ask());
    /// ```
    #[must_use]
    pub fn can_ask(&self) -> bool {
        self.stdin && self.stderr
    }
}

/// The terminal's own width (`TIOCGWINSZ`): most shells do not export
/// `COLUMNS`, so without this a table would rarely fit its terminal.
#[cfg(unix)]
fn terminal_columns() -> Option<usize> {
    let size = rustix::termios::tcgetwinsize(io::stdout()).ok()?;
    Some(usize::from(size.ws_col)).filter(|&columns| columns > 0)
}

/// No terminal query here: `COLUMNS` alone decides, which STD-01 R17 allows.
#[cfg(not(unix))]
fn terminal_columns() -> Option<usize> {
    None
}
