//! Call argument, profile and supervision behavior through the public API.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "integration tests create and inspect private Git fixtures and programs"
)]

use cw_git::test_support::{SEARCH_PATH, TestRepo};
use cw_git::{Call, Error, Git, Rev};
use cw_supervise::{End, Run};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, getpgid, kill_process, kill_process_group, test_kill_process};
use std::cell::RefCell;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io;
#[cfg(target_os = "macos")]
use std::mem::{MaybeUninit, size_of};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::rc::Rc;
use std::thread;
use std::time::{Duration, Instant};

/// Set only for the re-launched signal-death helper process.
const CASE: &str = "CW_GIT_SIGNAL_TEST";

/// Path where the nested-live helper publishes its fake Git PID.
const PID_FILE: &str = "CW_GIT_TEST_PID";

/// How long the outer signal-death test waits for its helper process.
const HELPER_DEADLINE: Duration = Duration::from_secs(20);

/// How long abort cleanup waits after `SIGTERM` for the helper's own
/// `cw_supervise::Run` guard to sweep and reap any nested Git process group.
/// Covers `cw_supervise`'s default 1 s grace, 2 s leader reap wait and 2 s
/// output drain wait, with margin.
const HELPER_STOP_GRACE: Duration = Duration::from_secs(8);

/// How long abort cleanup waits after escalating to `SIGKILL` before reporting
/// the helper unreaped.
const HELPER_REAP_WAIT: Duration = Duration::from_secs(2);

/// How long a regression test waits for a nested fixture process to appear.
const READY_DEADLINE: Duration = Duration::from_secs(10);

/// How long a regression test waits for a killed process to disappear.
const CHILD_REAP_WAIT: Duration = Duration::from_secs(5);

/// Poll interval while waiting on a helper process or fixture readiness file.
const POLL_INTERVAL: Duration = Duration::from_millis(10);

/// The low bits of a macOS process start time that hold its microseconds.
#[cfg(target_os = "macos")]
const MICROSECOND_BITS: u32 = 20;

/// Default bounded abort policy for isolated helpers.
const DEFAULT_ABORT: AbortPolicy = AbortPolicy {
    stop_grace: HELPER_STOP_GRACE,
    reap_wait: HELPER_REAP_WAIT,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Bounds for aborting a helper process.
#[derive(Clone, Copy, Debug)]
struct AbortPolicy {
    stop_grace: Duration,
    reap_wait: Duration,
}

/// Outcome of one nonblocking wait on a helper.
enum Poll {
    Exited(ExitStatus),
    Running,
    ReapedElsewhere,
    Failed(io::Error),
}

/// Outcome of a bounded wait loop on a helper.
enum WaitResult {
    Exited(ExitStatus),
    ReapedElsewhere,
    TimedOut { last_error: Option<io::Error> },
}

/// How abort cleanup left the helper process.
#[derive(Debug)]
enum StopOutcome {
    AlreadyExited(ExitStatus),
    TerminatedPolitely {
        status: ExitStatus,
        signal_errors: Vec<String>,
    },
    Killed {
        status: ExitStatus,
        signal_errors: Vec<String>,
        poll_error: Option<String>,
    },
    ReapedElsewhere,
    Unreaped {
        signal_errors: Vec<String>,
        poll_error: Option<String>,
    },
}

impl fmt::Display for StopOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExited(status) => write!(formatter, "helper already exited ({status})"),
            Self::TerminatedPolitely {
                status,
                signal_errors,
            } => write_stop(
                formatter,
                "helper stopped on SIGTERM",
                Some(*status),
                signal_errors,
                None,
            ),
            Self::Killed {
                status,
                signal_errors,
                poll_error,
            } => write_stop(
                formatter,
                "helper escalated to SIGKILL",
                Some(*status),
                signal_errors,
                poll_error.as_deref(),
            ),
            Self::ReapedElsewhere => {
                write!(formatter, "helper was reaped outside the watchdog")
            }
            Self::Unreaped {
                signal_errors,
                poll_error,
            } => write_stop(
                formatter,
                "helper remained unreaped after bounded abort",
                None,
                signal_errors,
                poll_error.as_deref(),
            ),
        }
    }
}

/// Isolated helper process guarded by bounded cooperative-then-forced stop.
struct Helper {
    child: Child,
    abort: AbortPolicy,
    exit: Option<ExitStatus>,
    reaped_elsewhere: bool,
}

impl Helper {
    fn start(case: &str, vars: &[(&str, &OsStr)], tmpdir: &Path) -> io::Result<Self> {
        let mut command = Command::new(env::current_exe()?);
        command
            .args(["--exact", "signal_death_helper", "--ignored", "--nocapture"])
            .env_clear()
            .env(CASE, case)
            .env("TMPDIR", tmpdir)
            .stdin(Stdio::null())
            .process_group(0);
        for &(name, value) in vars {
            command.env(name, value);
        }
        Self::from_command(command, DEFAULT_ABORT)
    }

    fn from_command(mut command: Command, abort: AbortPolicy) -> io::Result<Self> {
        let child = command.spawn()?;
        Ok(Self {
            child,
            abort,
            exit: None,
            reaped_elsewhere: false,
        })
    }

    fn pid(&self) -> Pid {
        Pid::from_child(&self.child)
    }

    /// Whether the watchdog already recorded consuming this helper's exit
    /// status (or that it was reaped elsewhere): proof that the helper, and
    /// anything it supervised and reaped with it, is no longer ours to
    /// probe or signal by number.
    fn reap_proved(&self) -> bool {
        self.exit.is_some() || self.reaped_elsewhere
    }

    fn signal_group(&self, signal: Signal, name: &str) -> Vec<String> {
        if self.reaped_elsewhere {
            return Vec::new();
        }
        let pid = self.pid();
        let mut errors = Vec::new();
        if let Err(error) = kill_process_group(pid, signal) {
            if error != Errno::SRCH {
                errors.push(format!("kill -{name} group {pid:?}: {error}"));
            }
            if let Err(leader_error) = kill_process(pid, signal)
                && leader_error != Errno::SRCH
            {
                errors.push(format!("kill -{name} leader {pid:?}: {leader_error}"));
            }
        }
        errors
    }

    fn wait(&mut self, deadline: Duration) -> Result<ExitStatus, String> {
        self.wait_with(deadline, Child::try_wait)
    }

    fn wait_with(
        &mut self,
        deadline: Duration,
        mut poll: impl FnMut(&mut Child) -> io::Result<Option<ExitStatus>>,
    ) -> Result<ExitStatus, String> {
        let until = Instant::now() + deadline;
        loop {
            match self.poll_once(&mut poll) {
                Poll::Exited(status) => return Ok(status),
                Poll::ReapedElsewhere => {
                    return Err("signal-death helper was reaped outside the watchdog".into());
                }
                Poll::Running => {
                    let now = Instant::now();
                    if now >= until {
                        let stop = self.stop(self.abort);
                        return Err(format!(
                            "signal-death helper did not finish within {deadline:?}; abort: {stop}"
                        ));
                    }
                    thread::sleep(POLL_INTERVAL.min(until - now));
                }
                Poll::Failed(error) if error.kind() == io::ErrorKind::Interrupted => {
                    let now = Instant::now();
                    if now >= until {
                        let stop = self.stop(self.abort);
                        return Err(format!(
                            "signal-death helper did not finish within {deadline:?} after EINTR; \
                             abort: {stop}"
                        ));
                    }
                }
                Poll::Failed(error) => {
                    let stop = self.stop(self.abort);
                    return Err(format!(
                        "signal-death helper poll failed: {error}; abort: {stop}"
                    ));
                }
            }
        }
    }

    fn read_pid_file(&mut self, path: &Path, deadline: Duration) -> Result<Pid, String> {
        let until = Instant::now() + deadline;
        loop {
            match self.poll_once(&mut Child::try_wait) {
                Poll::Exited(status) => {
                    return Err(format!("helper exited before publishing PID: {status}"));
                }
                Poll::ReapedElsewhere => {
                    return Err("helper was reaped before publishing PID".into());
                }
                Poll::Failed(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Poll::Failed(error) => {
                    let stop = self.stop(self.abort);
                    return Err(format!(
                        "helper poll failed while waiting for PID file: {error}; abort: {stop}"
                    ));
                }
                Poll::Running => {
                    if let Some(pid) = probe_pid(path).map_err(|error| error.to_string())? {
                        return Ok(pid);
                    }
                }
            }
            let now = Instant::now();
            if now >= until {
                let stop = self.stop(self.abort);
                return Err(format!(
                    "helper did not publish PID within {deadline:?}; abort: {stop}"
                ));
            }
            thread::sleep(POLL_INTERVAL.min(until - now));
        }
    }

    fn stop(&mut self, abort: AbortPolicy) -> StopOutcome {
        self.stop_with(abort, Child::try_wait)
    }

    fn stop_with(
        &mut self,
        abort: AbortPolicy,
        mut wait: impl FnMut(&mut Child) -> io::Result<Option<ExitStatus>>,
    ) -> StopOutcome {
        if let Some(status) = self.exit {
            return StopOutcome::AlreadyExited(status);
        }
        if self.reaped_elsewhere {
            return StopOutcome::ReapedElsewhere;
        }
        let mut poll_error = None;
        match self.poll_once(&mut wait) {
            Poll::Exited(status) => return StopOutcome::AlreadyExited(status),
            Poll::ReapedElsewhere => return StopOutcome::ReapedElsewhere,
            Poll::Running => {}
            Poll::Failed(error) => poll_error = Some(error),
        }

        // Send SIGTERM then SIGCONT so the helper's cw_supervise::Run guard
        // sweeps and reaps any nested Git process group before exiting.
        let mut signal_errors = self.signal_group(Signal::TERM, "SIGTERM");
        signal_errors.extend(self.signal_group(Signal::CONT, "SIGCONT"));
        match self.wait_bounded(abort.stop_grace, &mut wait) {
            WaitResult::Exited(status) => {
                return StopOutcome::TerminatedPolitely {
                    status,
                    signal_errors,
                };
            }
            WaitResult::ReapedElsewhere => return StopOutcome::ReapedElsewhere,
            WaitResult::TimedOut { last_error } => {
                if last_error.is_some() {
                    poll_error = last_error;
                }
            }
        }

        signal_errors.extend(self.signal_group(Signal::KILL, "SIGKILL"));
        match self.wait_bounded(abort.reap_wait, &mut wait) {
            WaitResult::Exited(status) => StopOutcome::Killed {
                status,
                signal_errors,
                poll_error: poll_error.map(|error| error.to_string()),
            },
            WaitResult::ReapedElsewhere => StopOutcome::ReapedElsewhere,
            WaitResult::TimedOut { last_error } => StopOutcome::Unreaped {
                signal_errors,
                poll_error: last_error.or(poll_error).map(|error| error.to_string()),
            },
        }
    }

    fn wait_bounded(
        &mut self,
        bound: Duration,
        wait: &mut impl FnMut(&mut Child) -> io::Result<Option<ExitStatus>>,
    ) -> WaitResult {
        let until = Instant::now() + bound;
        let mut last_error = None;
        loop {
            match self.poll_once(wait) {
                Poll::Exited(status) => return WaitResult::Exited(status),
                Poll::ReapedElsewhere => return WaitResult::ReapedElsewhere,
                Poll::Running => {}
                Poll::Failed(error) if error.kind() == io::ErrorKind::Interrupted => {
                    if Instant::now() >= until {
                        return WaitResult::TimedOut {
                            last_error: Some(error),
                        };
                    }
                    continue;
                }
                Poll::Failed(error) => last_error = Some(error),
            }
            let now = Instant::now();
            if now >= until {
                return WaitResult::TimedOut { last_error };
            }
            thread::sleep(POLL_INTERVAL.min(until - now));
        }
    }

    fn poll_once(
        &mut self,
        poll: &mut impl FnMut(&mut Child) -> io::Result<Option<ExitStatus>>,
    ) -> Poll {
        match poll(&mut self.child) {
            Ok(Some(status)) => {
                self.exit = Some(status);
                Poll::Exited(status)
            }
            Ok(None) => Poll::Running,
            Err(error) if is_echild(&error) => {
                self.reaped_elsewhere = true;
                Poll::ReapedElsewhere
            }
            Err(error) => Poll::Failed(error),
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if self.exit.is_none() && !self.reaped_elsewhere {
            let _ = self.stop(self.abort);
        }
    }
}

/// Kills a known descendant process on drop unless it was already confirmed
/// gone.
///
/// A pid alone names the fixture only until its supervising owner reaps it;
/// after that the number can name a replacement process. The guard therefore
/// records the original process's kernel start token beside the pid and
/// treats the fixture as present only while the pid still carries that
/// token. A caller holding a watchdog reap proof disarms it outright.
/// Either way, a
/// stale number is never probed or signaled as if it were the fixture
/// (STD-03 R20, R29).
struct PidGuard {
    pid: Option<Pid>,
    start: Option<u64>,
    probe: Box<dyn FnMut(Pid) -> Option<u64>>,
    signal: Box<dyn FnMut(Pid, Signal, bool)>,
}

impl PidGuard {
    fn new(pid: Pid) -> Self {
        Self {
            pid: Some(pid),
            start: process_start(pid),
            probe: Box::new(process_start),
            signal: Box::new(kernel_signal),
        }
    }

    fn with_ops(
        pid: Pid,
        start: Option<u64>,
        probe: Box<dyn FnMut(Pid) -> Option<u64>>,
        signal: Box<dyn FnMut(Pid, Signal, bool)>,
    ) -> Self {
        Self {
            pid: Some(pid),
            start,
            probe,
            signal,
        }
    }

    /// Stop owning the pid outright: an owner recorded reaping the
    /// fixture, so the number must never be probed or signaled again.
    fn disarm(&mut self) {
        self.pid = None;
        self.start = None;
    }

    fn gone_within(&mut self, within: Duration) -> bool {
        let (Some(pid), Some(start)) = (self.pid, self.start) else {
            // Disarmed, already confirmed gone, or the original identity
            // was never captured: nothing owned remains to probe.
            self.disarm();
            return true;
        };
        let until = Instant::now() + within;
        loop {
            if (self.probe)(pid) != Some(start) {
                // Absent, unreadable, or a replacement carrying another
                // start token: the original fixture is gone either way,
                // and the replacement is not ours to wait on.
                self.disarm();
                return true;
            }
            let now = Instant::now();
            if now >= until {
                return false;
            }
            thread::sleep(POLL_INTERVAL.min(until - now));
        }
    }
}

impl Drop for PidGuard {
    fn drop(&mut self) {
        let (Some(pid), Some(start)) = (self.pid, self.start) else {
            return;
        };
        if (self.probe)(pid) == Some(start) {
            (self.signal)(pid, Signal::KILL, true);
            (self.signal)(pid, Signal::KILL, false);
        }
    }
}

fn write_stop(
    formatter: &mut fmt::Formatter<'_>,
    label: &str,
    status: Option<ExitStatus>,
    signal_errors: &[String],
    poll_error: Option<&str>,
) -> fmt::Result {
    write!(formatter, "{label}")?;
    if let Some(status) = status {
        write!(formatter, " ({status})")?;
    }
    if !signal_errors.is_empty() {
        write!(formatter, "; signal errors: {}", signal_errors.join(", "))?;
    }
    if let Some(error) = poll_error {
        write!(formatter, "; poll error: {error}")?;
    }
    Ok(())
}

fn is_echild(error: &io::Error) -> bool {
    error.raw_os_error() == Some(Errno::CHILD.raw_os_error())
}

fn probe_pid(path: &Path) -> io::Result<Option<Pid>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text
            .strip_suffix('\n')
            .and_then(|value| value.parse().ok())
            .and_then(Pid::from_raw)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The kernel start token of `pid` while a process carries it: Linux field
/// 22 of `/proc/<pid>/stat`, clock ticks since boot. `None` when no process
/// carries the pid or the record cannot be read.
#[cfg(target_os = "linux")]
fn process_start(pid: Pid) -> Option<u64> {
    let raw = pid.as_raw_nonzero().get();
    let text = fs::read_to_string(format!("/proc/{raw}/stat")).ok()?;
    // The command name, field 2, may hold spaces and `)`, so the line is cut
    // at its last `)`. What follows starts at field 3, making the start
    // time, field 22, the twentieth field of the tail.
    let (_, tail) = text.rsplit_once(')')?;
    tail.split_whitespace().nth(19)?.parse().ok()
}

/// The kernel start token of `pid` while a process carries it: the macOS
/// start time from `proc_pidinfo`, seconds shifted left by the microsecond
/// bits. `None` when no process carries the pid or it cannot be described.
#[cfg(target_os = "macos")]
fn process_start(pid: Pid) -> Option<u64> {
    let raw = libc::pid_t::try_from(pid.as_raw_nonzero().get()).ok()?;
    let expected = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    let mut info = MaybeUninit::<libc::proc_bsdinfo>::uninit();
    // SAFETY: `info` has `expected` writable bytes, and the trailing
    // argument asks for zombie records too.
    let written = unsafe {
        libc::proc_pidinfo(
            raw,
            libc::PROC_PIDTBSDINFO,
            1,
            info.as_mut_ptr().cast(),
            expected,
        )
    };
    if written != expected {
        return None;
    }
    // SAFETY: libproc reported that it wrote the whole structure.
    let info = unsafe { info.assume_init() };
    let microseconds = info.pbi_start_tvusec.min((1 << MICROSECOND_BITS) - 1);
    Some((info.pbi_start_tvsec << MICROSECOND_BITS) | microseconds)
}

/// Send one signal to a process or its group. Callers gate this on a start
/// token match, so it never reaches a replacement process by number alone.
fn kernel_signal(pid: Pid, signal: Signal, group: bool) {
    if group {
        let _ = kill_process_group(pid, signal);
    } else {
        let _ = kill_process(pid, signal);
    }
}

/// A guard over recording probe and signal closures that append each call
/// to `log` and always report `seen_start` as the token at the pid.
fn recording_guard(
    pid: Pid,
    captured_start: u64,
    seen_start: u64,
    log: &Rc<RefCell<Vec<String>>>,
) -> PidGuard {
    let probe_log = Rc::clone(log);
    let signal_log = Rc::clone(log);
    PidGuard::with_ops(
        pid,
        Some(captured_start),
        Box::new(move |probed_pid| {
            probe_log.borrow_mut().push(format!("probe {probed_pid:?}"));
            Some(seen_start)
        }),
        Box::new(move |signaled_pid, signal, group| {
            signal_log
                .borrow_mut()
                .push(format!("signal {signaled_pid:?} {signal:?} group={group}"));
        }),
    )
}

fn isolated_vars() -> [(OsString, OsString); 4] {
    [
        ("PATH".into(), SEARCH_PATH.into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

fn script(path: &Path, body: &str) -> std::io::Result<()> {
    fs::write(path, format!("#!/bin/sh\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[test]
fn long_and_short_option_values_stay_values() -> TestResult {
    let repo = TestRepo::new()?;
    let git = repo.sealed();
    let short_value = "--no-verify";
    git.run(
        &Call::new("commit")
            .flag("--allow-empty")
            .value("-m", short_value),
    )?;

    let head = Rev::new("HEAD")?;
    let actual_message = git.run(
        &Call::new("log")
            .rev(&head)
            .flag("-1")
            .value("--format", "%s"),
    )?;
    assert_eq!(actual_message.stdout, b"--no-verify\n");

    let verify = git.run(
        &Call::new("log")
            .flag("-1")
            .value("--format", "--verify %s")
            .rev(&head),
    )?;
    assert_eq!(verify.stdout, b"--verify --no-verify\n");

    assert!(matches!(
        git.run(&Call::new("--git-dir").flag("/")),
        Err(Error::Failed { .. })
    ));
    Ok(())
}

#[test]
fn user_paths_stay_literal_with_or_without_magic_pathspecs() -> TestResult {
    let repo = TestRepo::new()?;
    for name in ["*.txt", "bait.txt", ":notes", "ignore.txt", "--stage"] {
        fs::write(repo.root().join(name), b"fixture")?;
    }
    repo.commit_all("paths")?;
    let literal = Call::new("ls-files")
        .flag("-z")
        .path("*.txt")
        .path(":notes")
        .path("--stage");
    let mixed = Call::new("ls-files")
        .flag("-z")
        .path("*.txt")
        .path(":notes")
        .path("--stage")
        .path("ignore.txt")
        .pathspec(":(exclude)ignore.txt");
    let explicit_glob = Call::new("ls-files").flag("-z").pathspec(":(glob)*.txt");

    let hostile = isolated_vars().into_iter().chain([
        ("GIT_LITERAL_PATHSPECS".into(), "1".into()),
        ("GIT_GLOB_PATHSPECS".into(), "1".into()),
        ("GIT_NOGLOB_PATHSPECS".into(), "1".into()),
        ("GIT_ICASE_PATHSPECS".into(), "1".into()),
    ]);
    let operator = Git::operator(repo.root(), hostile);
    for git in [repo.sealed(), &operator] {
        assert_eq!(git.run(&literal)?.stdout, b"*.txt\0--stage\0:notes\0");
        assert_eq!(git.run(&mixed)?.stdout, b"*.txt\0--stage\0:notes\0");
        assert_eq!(
            git.run(&explicit_glob)?.stdout,
            b"*.txt\0bait.txt\0ignore.txt\0"
        );
    }
    Ok(())
}

#[test]
fn repository_overrides_never_reach_the_operator_child() -> TestResult {
    let repo = TestRepo::new()?;
    let other = TestRepo::new()?;
    fs::write(repo.root().join("own"), b"one")?;
    repo.commit_all("own")?;
    fs::write(other.root().join("other"), b"two")?;
    other.commit_all("other")?;
    fs::write(repo.root().join("own"), b"modified")?;

    let local_vars = String::from_utf8(repo.git(["rev-parse", "--local-env-vars"])?.stdout)?;
    let supplied = local_vars
        .lines()
        .filter(|name| !matches!(*name, "GIT_DIR" | "GIT_INDEX_FILE" | "GIT_WORK_TREE"))
        .map(|name| (OsString::from(name), OsString::from("sentinel")));
    let vars = isolated_vars().into_iter().chain(supplied).chain([
        ("GIT_DIR".into(), other.root().join(".git").into_os_string()),
        (
            "GIT_INDEX_FILE".into(),
            other.root().join(".git/index").into_os_string(),
        ),
        ("GIT_WORK_TREE".into(), other.root().as_os_str().to_owned()),
        ("GIT_CONFIG_KEY_0".into(), "core.bare".into()),
        ("GIT_CONFIG_VALUE_0".into(), "true".into()),
        ("GIT_CEILING_DIRECTORIES".into(), "/".into()),
        ("GIT_TERMINAL_PROMPT".into(), "1".into()),
        ("GIT_NAMESPACE".into(), "other".into()),
    ]);
    let git = Git::operator(repo.root(), vars);
    assert_eq!(
        git.commit(&Rev::new("HEAD")?)?,
        repo.sealed().commit(&Rev::new("HEAD")?)?
    );
    let call = Call::new("status").flag("--porcelain=v1");
    assert_eq!(git.run(&call)?.stdout, b" M own\n");

    let command = git.command(&call);
    let env: std::collections::BTreeMap<_, _> = command.get_envs().collect();
    for denied in
        local_vars
            .lines()
            .chain(["GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0", "GIT_NAMESPACE"])
    {
        assert!(
            !env.contains_key(OsStr::new(denied)),
            "{denied} reached the child"
        );
    }
    assert_eq!(
        env.get(OsStr::new("GIT_CEILING_DIRECTORIES"))
            .copied()
            .flatten(),
        repo.root().parent().map(Path::as_os_str)
    );
    assert_eq!(
        env.get(OsStr::new("GIT_TERMINAL_PROMPT"))
            .copied()
            .flatten(),
        Some(OsStr::new("0"))
    );
    Ok(())
}

#[test]
fn sealed_calls_disable_hooks_fsmonitor_and_per_protocol_overrides() -> TestResult {
    let repo = TestRepo::new()?;
    fs::write(repo.root().join("tracked"), b"one")?;
    repo.commit_all("first")?;

    let hooks = repo.root().join(".git/fixture-hooks");
    fs::create_dir(&hooks)?;
    script(&hooks.join("pre-commit"), "printf hook > hook-marker")?;
    script(
        &repo.root().join(".git/fsmonitor"),
        "printf monitor > monitor-marker",
    )?;
    repo.git(["config", "--local", "core.hooksPath", ".git/fixture-hooks"])?;
    repo.git(["config", "--local", "core.fsmonitor", ".git/fsmonitor"])?;
    repo.git(["config", "--local", "protocol.allow", "never"])?;
    repo.git(["config", "--local", "protocol.file.allow", "always"])?;

    let other = TestRepo::new()?;
    other.git(["commit", "--allow-empty", "-qm", "remote seed"])?;
    repo.git([
        OsStr::new("remote"),
        OsStr::new("add"),
        OsStr::new("fixture"),
        other.root().as_os_str(),
    ])?;
    let git = repo.sealed();
    let status = Call::new("status").flag("--porcelain=v1");
    let commit = Call::new("commit")
        .flag("--allow-empty")
        .value("-m", "fixture");
    let fetch = Call::new("fetch").flag("fixture");

    git.run(&status)?;
    git.run(&commit)?;
    assert!(!repo.root().join("monitor-marker").exists());
    assert!(!repo.root().join("hook-marker").exists());
    assert!(matches!(
        git.run(&fetch),
        Err(Error::Failed {
            call: "fetch",
            code: Some(_),
            ..
        })
    ));
    assert!(matches!(
        git.commit(&Rev::new("refs/remotes/fixture/main")?),
        Err(Error::RevUnknown { .. })
    ));

    // The programs and local transport work when the operator opts in.
    let operator = Git::operator(repo.root(), isolated_vars());
    operator.run(&status)?;
    operator.run(&commit)?;
    assert_eq!(fs::read(repo.root().join("monitor-marker"))?, b"monitor");
    assert_eq!(fs::read(repo.root().join("hook-marker"))?, b"hook");
    operator.run(&fetch)?;
    assert_eq!(
        git.commit(&Rev::new("refs/remotes/fixture/main")?)?,
        other.sealed().commit(&Rev::new("HEAD")?)?
    );
    Ok(())
}

#[test]
fn operator_commit_uses_supplied_config_and_hook_environment() -> TestResult {
    let repo = TestRepo::new()?;
    let config = repo.root().join(".git/operator-config");
    fs::write(
        &config,
        b"[user]\nname = Operator Name\nemail = operator@example.invalid\n",
    )?;
    repo.git(["config", "--local", "--remove-section", "user"])?;
    let hook = repo.root().join(".git/hooks/pre-commit");
    fs::create_dir(repo.root().join(".git/hooks"))?;
    script(&hook, r#"printf '%s' "$CW_GIT_TEST_HOOK" > hook-marker"#)?;

    let vars = isolated_vars().into_iter().chain([
        ("GIT_CONFIG_GLOBAL".into(), config.into_os_string()),
        ("CW_GIT_TEST_HOOK".into(), "passed-through".into()),
    ]);
    let git = Git::operator(repo.root(), vars);
    git.run(
        &Call::new("commit")
            .flag("--allow-empty")
            .value("-m", "operator commit"),
    )?;
    assert_eq!(
        fs::read(repo.root().join("hook-marker"))?,
        b"passed-through"
    );
    let author = git.run(&Call::new("log").flag("-1").value("--format", "%an <%ae>"))?;
    assert_eq!(author.stdout, b"Operator Name <operator@example.invalid>\n");
    Ok(())
}

#[test]
fn accepted_exit_codes_and_stdout_limits() -> TestResult {
    let repo = TestRepo::new()?;
    let git = repo.sealed();
    fs::write(repo.root().join("file"), b"staged changes")?;
    repo.git(["add", "file"])?;
    let diff = Call::new("diff").flag("--cached").flag("--quiet");
    assert!(matches!(
        git.run(&diff),
        Err(Error::Failed {
            call: "diff",
            code: Some(1),
            ..
        })
    ));
    let reply = git.run(&diff.exits(&[0, 1]))?;
    assert_eq!(reply.code, 1);
    assert!(reply.stdout.is_empty());

    let version = git.run(&Call::new("version"))?.stdout;
    assert_eq!(
        git.run(&Call::new("version").stdout_cap(version.len()))?
            .stdout,
        version
    );
    assert!(matches!(
        git.run(&Call::new("version").stdout_cap(version.len() - 1)),
        Err(Error::OutputLimit { call: "version" })
    ));
    Ok(())
}

#[test]
fn timeout_applies_per_call_and_the_child_is_reaped() -> TestResult {
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let pid = repo.root().join("git-pid");
    script(
        &bin.join("git"),
        r#"printf '%s' "$$" > "$CW_GIT_TEST_PID"; trap '' TERM; exec /bin/sleep 30"#,
    )?;
    let git = Git::operator(
        repo.root(),
        [
            ("PATH".into(), bin.into_os_string()),
            ("CW_GIT_TEST_PID".into(), pid.clone().into_os_string()),
        ],
    )
    .deadline(Duration::from_secs(10))
    .grace(Duration::from_millis(10));
    let deadline = Duration::from_secs(1);
    let error = git.run(&Call::new("status").deadline(deadline));
    assert!(matches!(
        error,
        Err(Error::TimedOut { call: "status", deadline: actual }) if actual == deadline
    ));

    let pid = fs::read_to_string(pid)?;
    let mut ps = Command::new("/bin/ps");
    ps.args(["-p", &pid, "-o", "pid="]).env_clear();
    let outcome = Run::new(ps, Duration::from_secs(2)).run()?;
    assert!(matches!(outcome.end, End::Exited(status) if status.code() == Some(1)));
    assert!(outcome.stdout.bytes.is_empty());
    Ok(())
}

#[test]
fn stderr_is_bounded() -> TestResult {
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let git = Git::sealed(repo.root(), Some(bin.clone().into_os_string()));
    script(&bin.join("git"), "printf '%070000d' 0 >&2; exit 23")?;
    let result = git.run(&Call::new("status"));
    let Err(Error::Failed {
        call: "status",
        code: Some(23),
        stderr,
    }) = result
    else {
        return Err(format!("expected a Git exit failure, got {result:?}").into());
    };
    assert_eq!(stderr.len(), 64 << 10);
    assert!(stderr.ends_with("[stderr truncated]"));
    Ok(())
}

/// Re-launch this binary on the ignored signal-death helper, in its own
/// process group, so the death can neither be caused by a signal a
/// concurrent test's live `Run` sweeps into this process group nor reach
/// those tests. The outer test holds no `Run` while the helper runs.
#[test]
fn a_signal_death_has_no_exit_code() -> TestResult {
    let temp = tempfile::tempdir()?;
    let mut helper = Helper::start("signal", &[], temp.path())?;
    let status = helper.wait(HELPER_DEADLINE)?;
    assert!(
        status.success(),
        "isolated signal-death helper failed: {status}"
    );
    Ok(())
}

#[test]
fn watchdog_timeout_stops_helper_and_nested_git_process() -> TestResult {
    let temp = tempfile::tempdir()?;
    let pid_file = temp.path().join("nested.pid");
    let mut helper = Helper::start(
        "nested_live",
        &[(PID_FILE, pid_file.as_os_str())],
        temp.path(),
    )?;
    let nested_pid = helper.read_pid_file(&pid_file, READY_DEADLINE)?;
    let mut nested_guard = PidGuard::new(nested_pid);
    assert!(test_kill_process(nested_pid).is_ok());
    assert_ne!(
        getpgid(Some(nested_pid))?,
        getpgid(Some(helper.pid()))?,
        "nested Git process must run in its own process group"
    );

    let started = Instant::now();
    let outcome = helper.wait_with(Duration::from_millis(100), Child::try_wait);
    let elapsed = started.elapsed();
    // Confirm the nested fixture before any assertion can unwind past the
    // guard: the wait let the helper reap it, so only the captured start
    // token still tells the original from any replacement at that number.
    let nested_gone = nested_guard.gone_within(CHILD_REAP_WAIT);
    let error = outcome
        .err()
        .ok_or("timeout watchdog returned success for a live nested Git helper")?;

    assert!(
        error.contains("did not finish within"),
        "expected timeout diagnostic, got: {error}"
    );
    assert!(
        error.contains("helper stopped on SIGTERM"),
        "expected cooperative SIGTERM cleanup, got: {error}"
    );
    assert_eq!(
        helper.exit.and_then(|status| status.signal()),
        Some(Signal::TERM.as_raw())
    );
    assert!(
        helper.reap_proved(),
        "watchdog did not record reaping the helper"
    );
    assert!(
        elapsed < HELPER_STOP_GRACE + HELPER_REAP_WAIT,
        "watchdog exceeded its abort bound: {elapsed:?}"
    );
    assert!(
        nested_gone,
        "nested Git process {nested_pid:?} survived watchdog timeout abort"
    );
    Ok(())
}

#[test]
fn watchdog_poll_error_stops_helper_and_nested_git_process() -> TestResult {
    let temp = tempfile::tempdir()?;
    let pid_file = temp.path().join("nested.pid");
    let mut helper = Helper::start(
        "nested_live",
        &[(PID_FILE, pid_file.as_os_str())],
        temp.path(),
    )?;
    let nested_pid = helper.read_pid_file(&pid_file, READY_DEADLINE)?;
    let mut nested_guard = PidGuard::new(nested_pid);
    assert!(test_kill_process(nested_pid).is_ok());
    assert_ne!(
        getpgid(Some(nested_pid))?,
        getpgid(Some(helper.pid()))?,
        "nested Git process must run in its own process group"
    );

    let started = Instant::now();
    let outcome = helper.wait_with(HELPER_DEADLINE, |_| {
        Err(io::Error::other("injected poll error"))
    });
    let elapsed = started.elapsed();
    // Confirm the nested fixture before any assertion can unwind past the
    // guard: the wait let the helper reap it, so only the captured start
    // token still tells the original from any replacement at that number.
    let nested_gone = nested_guard.gone_within(CHILD_REAP_WAIT);
    let error = outcome
        .err()
        .ok_or("poll-error watchdog returned success for a live nested Git helper")?;

    assert!(
        error.contains("injected poll error"),
        "expected poll-error diagnostic, got: {error}"
    );
    assert!(
        error.contains("helper stopped on SIGTERM"),
        "expected cooperative SIGTERM cleanup, got: {error}"
    );
    assert_eq!(
        helper.exit.and_then(|status| status.signal()),
        Some(Signal::TERM.as_raw())
    );
    assert!(
        helper.reap_proved(),
        "watchdog did not record reaping the helper"
    );
    assert!(
        elapsed < HELPER_STOP_GRACE + HELPER_REAP_WAIT,
        "watchdog exceeded its abort bound: {elapsed:?}"
    );
    assert!(
        nested_gone,
        "nested Git process {nested_pid:?} survived watchdog poll-error abort"
    );
    Ok(())
}

#[test]
fn watchdog_escalates_to_sigkill_within_bound() -> TestResult {
    let temp = tempfile::tempdir()?;
    let pid_file = temp.path().join("ignored.pid");
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(
            "trap '' TERM; printf '%s\\n' \"$$\" > \"$1.tmp\" && mv \"$1.tmp\" \"$1\"; \
             exec /bin/sleep 30",
        )
        .arg("sh")
        .arg(&pid_file)
        .env_clear()
        .env("PATH", SEARCH_PATH)
        .stdin(Stdio::null())
        .process_group(0);
    let abort = AbortPolicy {
        stop_grace: Duration::from_millis(150),
        reap_wait: Duration::from_secs(2),
    };
    let mut helper = Helper::from_command(command, abort)?;
    let child_pid = helper.read_pid_file(&pid_file, READY_DEADLINE)?;
    let mut child_guard = PidGuard::new(child_pid);

    let started = Instant::now();
    let outcome = helper.wait_with(Duration::from_millis(100), Child::try_wait);
    let elapsed = started.elapsed();
    // Confirm the fixture before any assertion can unwind past the guard:
    // the wait consumed the child's exit status, so only the captured
    // start token still tells the original from any replacement.
    let child_gone = child_guard.gone_within(CHILD_REAP_WAIT);
    let error = outcome
        .err()
        .ok_or("watchdog returned success for a SIGTERM-ignoring helper")?;

    assert!(
        error.contains("helper escalated to SIGKILL"),
        "expected SIGKILL escalation diagnostic, got: {error}"
    );
    assert_eq!(
        helper.exit.and_then(|status| status.signal()),
        Some(Signal::KILL.as_raw())
    );
    assert!(
        helper.reap_proved(),
        "watchdog did not record reaping the helper"
    );
    assert!(
        elapsed < Duration::from_secs(3),
        "SIGKILL escalation exceeded its bound: {elapsed:?}"
    );
    assert!(
        child_gone,
        "helper {child_pid:?} survived SIGKILL escalation"
    );
    Ok(())
}

#[test]
fn stale_pid_guard_never_probes_or_signals_a_replacement() -> TestResult {
    let pid = Pid::from_raw(424_242).ok_or("fake pid must be valid")?;
    let original_start = 1_111_u64;
    let replacement_start = 2_222_u64;

    // Modeled reap proof: the watchdog recorded reaping the fixture and
    // disarmed the guard, so the number now naming a replacement must
    // never be probed or signaled through the guard again.
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    {
        let mut guard = recording_guard(pid, original_start, replacement_start, &log);
        guard.disarm();
        assert!(guard.gone_within(Duration::ZERO));
    }
    assert!(
        log.borrow().is_empty(),
        "disarmed guard touched the stale pid: {log:?}"
    );

    // Modeled reassignment without a disarm: the pid carries a replacement
    // start token, so the guard reads the original as gone after one
    // identity probe and stays silent on drop.
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    {
        let mut guard = recording_guard(pid, original_start, replacement_start, &log);
        assert!(guard.gone_within(Duration::ZERO));
    }
    {
        let entries = log.borrow();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.starts_with("probe"))
                .count(),
            1,
            "reassigned guard should probe identity once: {entries:?}"
        );
        assert!(
            entries.iter().all(|entry| !entry.starts_with("signal")),
            "reassigned guard signaled a replacement: {entries:?}"
        );
    }

    // Matching token: the guard still terminates its owned fixture on
    // drop, group first, then the leader.
    let log: Rc<RefCell<Vec<String>>> = Rc::default();
    {
        let mut guard = recording_guard(pid, original_start, original_start, &log);
        assert!(!guard.gone_within(Duration::ZERO));
    }
    {
        let entries = log.borrow();
        let signals: Vec<&String> = entries
            .iter()
            .filter(|entry| entry.starts_with("signal"))
            .collect();
        assert_eq!(
            signals.len(),
            2,
            "owned fixture was not terminated: {entries:?}"
        );
        assert!(
            signals[0].contains("group=true"),
            "group must be signaled first: {entries:?}"
        );
        assert!(
            signals[1].contains("group=false"),
            "leader must be signaled second: {entries:?}"
        );
    }
    Ok(())
}

#[test]
fn watchdog_abort_is_bounded_when_reaping_fails() -> TestResult {
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "exec /bin/sleep 30"])
        .env_clear()
        .stdin(Stdio::null())
        .process_group(0);
    let abort = AbortPolicy {
        stop_grace: Duration::from_millis(100),
        reap_wait: Duration::from_millis(100),
    };
    let mut helper = Helper::from_command(command, abort)?;
    let started = Instant::now();
    let outcome = helper.stop_with(abort, |_| Err(io::Error::other("injected reap error")));
    let elapsed = started.elapsed();
    let StopOutcome::Unreaped { poll_error, .. } = outcome else {
        return Err(format!("expected Unreaped outcome, got {outcome:?}").into());
    };
    assert_eq!(poll_error.as_deref(), Some("injected reap error"));
    assert!(
        elapsed < Duration::from_secs(2),
        "abort with persistent poll error exceeded its bound: {elapsed:?}"
    );
    // Reap the killed helper with the real try_wait before returning.
    let cleanup = helper.stop(DEFAULT_ABORT);
    assert!(
        matches!(
            cleanup,
            StopOutcome::AlreadyExited(_)
                | StopOutcome::TerminatedPolitely { .. }
                | StopOutcome::Killed { .. }
        ),
        "expected real cleanup to reap helper, got {cleanup:?}"
    );
    Ok(())
}

/// Entry point launched by [`a_signal_death_has_no_exit_code`] and the
/// watchdog abort tests with its own process group and no other test's live
/// `Run` beside it.
#[test]
#[ignore = "entry point for the isolated signal-death helper"]
fn signal_death_helper() -> TestResult {
    let Some(case) = env::var_os(CASE) else {
        return Ok(());
    };
    match case.to_str() {
        Some("signal") => run_signal_case(),
        Some("nested_live") => run_nested_live_case(),
        other => Err(format!("unknown signal helper case: {other:?}").into()),
    }
}

fn run_signal_case() -> TestResult {
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let git = Git::sealed(repo.root(), Some(bin.clone().into_os_string()));
    script(&bin.join("git"), "kill -TERM $$")?;
    let result = git.run(&Call::new("status").exits(&[0, 143]));
    let Err(Error::Failed {
        call: "status",
        code: None,
        ..
    }) = result
    else {
        return Err(format!("expected a Git signal failure, got {result:?}").into());
    };
    Ok(())
}

fn run_nested_live_case() -> TestResult {
    let pid_file = env::var_os(PID_FILE)
        .ok_or_else(|| format!("missing {PID_FILE} for nested_live helper"))?;
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let git = Git::operator(
        repo.root(),
        [
            ("PATH".into(), bin.clone().into_os_string()),
            (PID_FILE.into(), pid_file),
        ],
    );
    script(
        &bin.join("git"),
        r#"printf '%s\n' "$$" > "$CW_GIT_TEST_PID.tmp" && /bin/mv "$CW_GIT_TEST_PID.tmp" "$CW_GIT_TEST_PID"; trap '' TERM; exec /bin/sleep 30"#,
    )?;
    let result = git.run(&Call::new("status"));
    Err(format!("nested Git returned before watchdog abort: {result:?}").into())
}

#[test]
fn command_uses_the_same_arguments_and_environment_as_run() -> TestResult {
    let repo = TestRepo::new()?;
    let input = b"bytes\nwith\0binary".to_vec();
    let call = Call::new("hash-object")
        .flag("--stdin")
        .stdin(input.clone());
    let operator = Git::operator(repo.root(), isolated_vars());
    for git in [repo.sealed(), &operator] {
        let run = git.run(&call)?;
        let command = git.command(&call);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(&args[args.len() - 2..], ["hash-object", "--stdin"]);
        let direct = Run::new(command, Duration::from_secs(10))
            .stdin(input.clone())
            .run()?;
        assert!(matches!(direct.end, End::Exited(status) if status.code() == Some(run.code)));
        assert_eq!(direct.stdout.bytes, run.stdout);
    }
    Ok(())
}

#[test]
fn command_orders_global_options_and_path_operands() -> TestResult {
    let repo = TestRepo::new()?;
    let git = Git::operator(repo.root(), isolated_vars());
    let root = repo.root().as_os_str().to_os_string();
    let head = Rev::new("HEAD")?;

    let no_paths: Vec<_> = git
        .command(&Call::new("rev-parse").flag("--verify").rev(&head))
        .get_args()
        .map(OsStr::to_os_string)
        .collect();
    assert_eq!(
        no_paths,
        vec![
            "--no-pager".into(),
            "-C".into(),
            root.clone(),
            "rev-parse".into(),
            "--verify".into(),
            "HEAD".into(),
        ]
    );

    let literal_paths: Vec<_> = git
        .command(&Call::new("ls-files").path("first").path("second"))
        .get_args()
        .map(OsStr::to_os_string)
        .collect();
    assert_eq!(
        literal_paths,
        vec![
            "--no-pager".into(),
            "-C".into(),
            root.clone(),
            "--literal-pathspecs".into(),
            "ls-files".into(),
            "--".into(),
            "first".into(),
            "second".into(),
        ]
    );

    let mixed_paths: Vec<_> = git
        .command(
            &Call::new("ls-files")
                .path("first")
                .pathspec(":(glob)second")
                .path("third"),
        )
        .get_args()
        .map(OsStr::to_os_string)
        .collect();
    assert_eq!(
        mixed_paths,
        vec![
            "--no-pager".into(),
            "-C".into(),
            root,
            "ls-files".into(),
            "--".into(),
            ":(literal)first".into(),
            ":(glob)second".into(),
            ":(literal)third".into(),
        ]
    );
    Ok(())
}
