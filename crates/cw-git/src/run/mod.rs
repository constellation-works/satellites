//! One repository's Git commands and their supervised replies.

#[cfg(test)]
mod tests;

use cw_supervise::{Cap, Captured, End, Run};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::call::PathMode;
use crate::profile::Profile;
use crate::{Call, Error};

const DEFAULT_DEADLINE: Duration = Duration::from_secs(60);

const STDERR_CAP: usize = 64 << 10;

/// A repository root and the policy for running Git there.
///
/// Pass an absolute, physically resolved root. A custom ceiling must be a
/// physically resolved ancestor. A root or ceiling with a `..` component is
/// not physically resolved, and discovery is then not confined to it. Git
/// uses a colon-separated ceiling list, so the ceiling cannot contain a colon.
#[must_use]
pub struct Git {
    root: PathBuf,
    profile: Profile,
    ceiling: Option<PathBuf>,
    deadline: Duration,
    grace: Option<Duration>,
}

impl Git {
    /// Run sealed Git at `root` with the supplied `PATH`, if any.
    pub fn sealed(root: impl Into<PathBuf>, search_path: Option<OsString>) -> Self {
        Self::new(root.into(), Profile::Sealed(search_path))
    }

    /// Run Git on the operator's behalf with their captured environment.
    ///
    /// The operator's configuration and helpers apply. Repository-local
    /// environment overrides are filtered out. When the call supplies literal
    /// paths or source-written pathspecs, the builder controls pathspec
    /// interpretation by stripping Git's pathspec environment variables.
    pub fn operator<I>(root: impl Into<PathBuf>, vars: I) -> Self
    where
        I: IntoIterator<Item = (OsString, OsString)>,
    {
        Self::new(root.into(), Profile::Operator(vars.into_iter().collect()))
    }

    fn new(root: PathBuf, profile: Profile) -> Self {
        Self {
            root,
            profile,
            ceiling: None,
            deadline: DEFAULT_DEADLINE,
            grace: None,
        }
    }

    /// Run a Git call under a deadline, with bounded capture and a process
    /// group sweep.
    ///
    /// # Errors
    ///
    /// Returns an error for an unaccepted exit or a signal, a start failure,
    /// timeout, stdout overflow or incomplete capture.
    pub fn run(&self, call: &Call) -> Result<Reply, Error> {
        self.run_command(call, self.command(call))
    }

    /// Build the child with the arguments and environment [`Git::run`] uses.
    ///
    /// Stdin is set to EOF. A caller using another supervisor supplies any
    /// input bytes and applies its own deadline, caps, exit-code policy and
    /// process group supervision. Git rejects an invalid root, ceiling or
    /// subcommand before running the subcommand.
    pub fn command(&self, call: &Call) -> Command {
        let paths = call.path_mode();
        let (mut command, valid_location) = self.base_command(paths);
        if valid_location && is_subcommand(OsStr::new(call.subcommand)) {
            call.append_to(&mut command, paths);
        } else {
            // A missing global -C operand produces a Git usage failure.
            // Never hand an invalid subcommand or an ineffective ceiling to Git.
            command.arg("-C");
        }
        command
    }

    pub(crate) fn execute(&self, call: &Call, command: Command) -> Result<Execution, Error> {
        let deadline = call.deadline.unwrap_or(self.deadline);
        let mut run = Run::new(command, deadline)
            .stdout(Cap::kill(call.stdout_cap))
            .stderr(Cap::truncate(STDERR_CAP));
        if let Some(grace) = self.grace {
            run = run.grace(grace);
        }
        if let Some(bytes) = &call.stdin {
            run = run.stdin(bytes.clone());
        }
        let outcome = run.run().map_err(Error::Unavailable)?;
        let name = call.subcommand;
        match outcome.end {
            End::Exited(status) => {
                let code = status.code().filter(|code| call.exits.contains(code));
                match code {
                    Some(code) if outcome.stdout.complete => Ok(Execution::Reply(Reply {
                        code,
                        stdout: outcome.stdout.bytes,
                    })),
                    Some(_) => Err(Error::Unreadable { call: name }),
                    None => Err(Error::Failed {
                        call: name,
                        code: status.code(),
                        stderr: diagnostic(outcome.stderr),
                    }),
                }
            }
            End::TimedOut => Err(Error::TimedOut {
                call: name,
                deadline,
            }),
            End::OutputLimit => Ok(Execution::OutputLimit(outcome.stdout.bytes)),
            End::Interrupted(signal) => Err(Error::Interrupted { call: name, signal }),
        }
    }

    #[cfg(feature = "test-support")]
    pub(crate) fn run_fixture<I, S>(&self, args: I) -> Result<Reply, Error>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let (mut command, valid_location) = self.base_command(PathMode::Inherited);
        let mut args = args.into_iter();
        match args.next() {
            Some(name) if valid_location && is_subcommand(name.as_ref()) => {
                command.arg(name).args(args);
            }
            _ => {
                command.arg("-C");
            }
        }
        self.run_command(&Call::new("test-setup"), command)
    }

    fn run_command(&self, call: &Call, command: Command) -> Result<Reply, Error> {
        match self.execute(call, command)? {
            Execution::Reply(reply) => Ok(reply),
            Execution::OutputLimit(_) => Err(Error::OutputLimit {
                call: call.subcommand,
            }),
        }
    }

    fn base_command(&self, paths: PathMode) -> (Command, bool) {
        let mut command = Command::new("git");
        command.arg("--no-pager").arg("-C").arg(&self.root);
        command.stdin(Stdio::null());
        self.profile.apply(&mut command, paths);

        let ceiling = self
            .ceiling
            .as_deref()
            .unwrap_or_else(|| self.root.parent().unwrap_or(&self.root));
        command.env("GIT_CEILING_DIRECTORIES", ceiling);
        let valid_location = self.root.is_absolute()
            && ceiling.is_absolute()
            && !ceiling.as_os_str().as_encoded_bytes().contains(&b':')
            && match self.root.parent() {
                Some(parent) => parent.starts_with(ceiling),
                None => ceiling == Path::new("/"),
            };
        (command, valid_location)
    }

    /// Stop discovery before Git checks this ancestor. The default is the
    /// root's parent, which confines discovery to a physically resolved root.
    /// With a `..` component in the root or the ceiling, discovery is not
    /// confined.
    pub fn ceiling(mut self, dir: impl Into<PathBuf>) -> Self {
        self.ceiling = Some(dir.into());
        self
    }

    /// Set the deadline for calls with no override. The default is 60 seconds.
    pub fn deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// Set the wait between the polite and forced stops. The default is
    /// [`cw_supervise::Run`]'s grace.
    pub fn grace(mut self, grace: Duration) -> Self {
        self.grace = Some(grace);
        self
    }
}

/// An accepted exit code and its complete standard output.
#[derive(Debug)]
#[non_exhaustive]
pub struct Reply {
    /// The exit code, among the call's accepted codes.
    pub code: i32,
    /// The full bytes of stdout.
    pub stdout: Vec<u8>,
}

pub(crate) enum Execution {
    Reply(Reply),
    OutputLimit(Vec<u8>),
}

fn is_subcommand(name: &OsStr) -> bool {
    name.as_encoded_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
}

fn diagnostic(capture: Captured) -> String {
    let text = String::from_utf8_lossy(&capture.bytes);
    let marker = if capture.truncated || text.len() > STDERR_CAP {
        "\n[stderr truncated]"
    } else if !capture.complete {
        "\n[stderr incomplete]"
    } else {
        ""
    };
    let mut end = text.len().min(STDERR_CAP - marker.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut stderr = text[..end].to_owned();
    stderr.push_str(marker);
    stderr
}
