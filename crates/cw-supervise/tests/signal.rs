//! Process-wide signal handling through the public run API.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "the fixture starts the isolated supervisor helper, reads its readiness and result \
        files, and copies that helper's HOME and leash onto fixture commands"
)]

mod support;

#[path = "../src/signal"]
mod signal {
    mod action;
    #[path = "tests/fixture.rs"]
    pub(super) mod fixture;
}

use cw_supervise::{End, Error, Finish, Outcome, Run, StopSignal};
use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, getpid, kill_process, waitid};
use std::env;
use std::io;
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use signal::fixture;
use support::{LEASH, Reaper, TestResult, gone_within, holding_perl, holding_sh, leash_in, sh};

const CASE: &str = "CW_SUPERVISE_SIGNAL_TEST";

const WAIT: Duration = Duration::from_secs(5);

const DEADLINE: Duration = Duration::from_secs(20);

const SIGNALS: [Signal; 3] = [Signal::INT, Signal::TERM, Signal::HUP];

static CAUGHT: AtomicBool = AtomicBool::new(false);

/// The test harness is its own explicit helper. The outer test never
/// changes a process-wide disposition or waits on the processes under Run.
struct Helper {
    child: Child,
    root: std::path::PathBuf,
}

impl Helper {
    fn start(case: &str, root: &Path) -> io::Result<Self> {
        Command::new(env::current_exe()?)
            .args(["--exact", "signal_helper", "--ignored", "--nocapture"])
            .env_clear()
            .env("HOME", root)
            .env(CASE, case)
            // What the helper's fixtures wait on, for a test with a Reaper.
            .env(LEASH, leash_in(root))
            .current_dir(root)
            .stdin(Stdio::null())
            .process_group(0)
            .spawn()
            .map(|child| Self {
                child,
                root: root.to_owned(),
            })
    }

    fn start_with_blocked(case: &str, root: &Path, signal: Signal) -> io::Result<Self> {
        let _restore = fixture::block_for_spawn(signal)?;
        Self::start(case, root)
    }

    fn signal(&self, signal: Signal) -> io::Result<()> {
        kill_process(Pid::from_child(&self.child), signal).map_err(Into::into)
    }

    fn wait(&mut self) -> io::Result<ExitStatus> {
        poll_for(DEADLINE, || self.child.try_wait())
    }

    fn wait_for(&mut self, name: &str) -> io::Result<()> {
        let path = self.root.join(name);
        self.until_ready(|| Ok(path.try_exists()?.then_some(())))
    }

    fn read_pid(&mut self, path: &Path) -> io::Result<Pid> {
        self.until_ready(|| probe_pid(path))
    }

    fn until_ready<T>(
        &mut self,
        mut ready: impl FnMut() -> io::Result<Option<T>>,
    ) -> io::Result<T> {
        poll(|| match self.child.try_wait()? {
            Some(status) => Err(io::Error::other(format!(
                "helper exited before readiness: {status}"
            ))),
            None => ready(),
        })
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = poll(|| self.child.try_wait());
        }
    }
}

#[test]
fn default_stop_signals_sweep_the_group_then_end_the_helper() -> TestResult {
    for signal in SIGNALS {
        let root = tempfile::tempdir()?;
        let _reaper = Reaper::new(root.path())?;
        let leader = root.path().join("child");
        let descendant = root.path().join("grandchild");
        let mut helper = Helper::start("live", root.path())?;
        let leader = helper.read_pid(&leader)?;
        let descendant = helper.read_pid(&descendant)?;
        helper.signal(signal)?;
        assert_eq!(helper.wait()?.signal(), Some(signal.as_raw()));
        for pid in [leader, descendant] {
            assert!(
                gone_within(pid.as_raw_nonzero().get(), WAIT),
                "{signal:?} left {pid:?} alive after the helper ended"
            );
        }
    }
    Ok(())
}

#[test]
fn an_ignored_hangup_stays_ignored() -> TestResult {
    run_helper("ignored")
}

#[test]
fn a_custom_term_handler_runs_and_stays_installed() -> TestResult {
    run_helper("caught")
}

#[test]
fn all_actions_are_restored_after_success_and_spawn_failure() -> TestResult {
    run_helper("restore")
}

#[test]
fn concurrent_runs_both_stop_before_the_helper_ends() -> TestResult {
    send_term_to_slow_run("concurrent", &["child", "grandchild", "slow"], &[])
}

#[test]
fn a_run_started_after_a_signal_was_recorded_does_not_spawn() -> TestResult {
    send_term_to_slow_run("pending", &["slow"], &[])
}

#[test]
fn a_real_signal_goes_before_a_stop_handle() -> TestResult {
    // `asked` says that the live run has acted on its accepted stop.
    send_term_to_slow_run("stop", &["child", "grandchild", "slow"], &["asked"])
}

#[test]
fn a_child_stopped_at_the_deadline_handles_term_during_grace() -> TestResult {
    run_helper("stopped")
}

#[test]
fn a_blocked_process_signal_after_run_reaches_the_caller_instead_of_the_collector() -> TestResult {
    let root = tempfile::tempdir()?;
    let mut helper = Helper::start_with_blocked("after_run", root.path(), Signal::USR1)?;
    let status = helper.wait()?;
    assert!(status.success(), "helper failed in after_run: {status}");
    Ok(())
}

/// Entry point launched by Helper::start with its own signal dispositions.
#[test]
#[ignore = "entry point for the isolated signal test helper"]
fn signal_helper() -> TestResult {
    let Ok(case) = env::var(CASE) else {
        return Ok(());
    };
    match case.as_str() {
        "live" => live(),
        "ignored" => keep_own_action(Signal::HUP, libc::SIG_IGN),
        "caught" => keep_own_action(Signal::TERM, catch as extern "C" fn(libc::c_int) as _),
        "restore" => restored_after_run(),
        "concurrent" => concurrent(),
        "pending" => already_pending(),
        "stop" => stop_with_signal(),
        "stopped" => stopped_at_deadline(),
        "after_run" => after_run(),
        case => Err(format!("unknown signal fixture: {case}").into()),
    }
}

fn live() -> TestResult {
    for signal in SIGNALS {
        fixture::set(signal, libc::SIG_DFL)?;
    }
    let outcome = Run::new(child_with_grandchild(), DEADLINE).run()?;
    await_redelivery(&outcome)
}

/// `HOME` the isolated helper was given: a private temporary root.
#[expect(
    clippy::expect_used,
    reason = "the isolated helper always sets HOME before a fixture is built"
)]
fn fixture_home() -> PathBuf {
    PathBuf::from(env::var_os("HOME").expect("the isolated helper sets HOME"))
}

/// The helper publishes the parent's leash. The fixture environment is
/// cleared, so the leash is set again on the command.
fn pass_leash(command: &mut Command) {
    if let Some(leash) = env::var_os(LEASH) {
        command.env(LEASH, leash);
    }
}

fn child_with_grandchild() -> Command {
    let mut command = holding_sh(
        &fixture_home(),
        r#"
        hold 30 &
        grandchild=$!
        trap 'printf "terminated\n"; wait "$grandchild"; exit 0' TERM
        printf '%s\n' "$grandchild" > grandchild
        printf '%s\n' "$$" > child
        wait "$grandchild"
        "#,
        &[],
    );
    pass_leash(&mut command);
    command
}

fn run_helper(case: &str) -> TestResult {
    let root = tempfile::tempdir()?;
    let _reaper = Reaper::new(root.path())?;
    let child = root.path().join("child");
    let mut helper = Helper::start(case, root.path())?;
    assert!(helper.wait()?.success(), "helper failed in {case}");
    if child.exists() {
        let pid = read_pid(&child)?;
        assert!(gone_within(pid.as_raw_nonzero().get(), WAIT));
    }
    Ok(())
}

/// Send `SIGTERM` to the helper once it has written every pid file and then
/// every mark.
fn send_term_to_slow_run(case: &str, pid_files: &[&str], marks: &[&str]) -> TestResult {
    let root = tempfile::tempdir()?;
    let _reaper = Reaper::new(root.path())?;
    let mut helper = Helper::start(case, root.path())?;
    let pids = pid_files
        .iter()
        .map(|file| helper.read_pid(&root.path().join(file)))
        .collect::<Result<Vec<_>, _>>()?;
    for mark in marks {
        helper.wait_for(mark)?;
    }
    helper.signal(Signal::TERM)?;
    helper.wait_for("checked")?;
    std::fs::write(root.path().join("release"), b"")?;
    assert_eq!(helper.wait()?.signal(), Some(Signal::TERM.as_raw()));
    for pid in pids {
        assert!(
            gone_within(pid.as_raw_nonzero().get(), WAIT),
            "{case} left {pid:?} alive"
        );
    }
    Ok(())
}

fn keep_own_action(signal: Signal, handler: libc::sighandler_t) -> TestResult {
    fixture::set(signal, handler)?;
    let before = fixture::snapshot(signal)?;
    let outcome = start_run(waiting_child("child", None, None), WAIT);
    read_pid(Path::new("child"))?;
    fixture::raise(signal)?;
    if signal == Signal::TERM {
        assert!(
            CAUGHT.load(Ordering::Relaxed),
            "custom handler was replaced"
        );
    }
    std::fs::write("release", b"")?;
    let outcome = outcome.recv_timeout(WAIT)??;
    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    assert_eq!(fixture::snapshot(signal)?, before);
    Ok(())
}

extern "C" fn catch(_: libc::c_int) {
    CAUGHT.store(true, Ordering::Relaxed);
}

fn restored_after_run() -> TestResult {
    fixture::set(Signal::INT, libc::SIG_DFL)?;
    fixture::set(Signal::TERM, catch as extern "C" fn(libc::c_int) as _)?;
    fixture::set(Signal::HUP, libc::SIG_IGN)?;
    let before = SIGNALS.map(fixture::snapshot);
    let [int, term, hup] = before;
    let before = [int?, term?, hup?];
    let outcome = Run::new(sh("exit 0", &[]), WAIT).run()?;
    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    assert_restored(before)?;
    assert!(matches!(
        Run::new(Command::new("./no-such-child"), WAIT).run(),
        Err(Error::Spawn { source, .. }) if source.kind() == io::ErrorKind::NotFound
    ));
    assert_restored(before)?;
    Ok(())
}

fn assert_restored(before: [(libc::sighandler_t, libc::c_int, bool); 3]) -> TestResult {
    for (signal, action) in SIGNALS.into_iter().zip(before) {
        assert_eq!(
            fixture::snapshot(signal)?,
            action,
            "{signal:?} action changed"
        );
    }
    Ok(())
}

fn concurrent() -> TestResult {
    fixture::set(Signal::TERM, libc::SIG_DFL)?;
    let slow = start_run(slow_child(), WAIT + WAIT);
    let first = start_run(child_with_grandchild(), WAIT);
    let outcome = first.recv_timeout(WAIT + WAIT)??;
    assert_interrupted(&outcome);
    assert_eq!(outcome.stdout.bytes, b"terminated\n");
    wait_for_path(Path::new("stopping"))?;
    finish_slow_run(slow)
}

fn already_pending() -> TestResult {
    fixture::set(Signal::TERM, libc::SIG_DFL)?;
    let slow = start_run(slow_child(), WAIT + WAIT);
    // The slow worker and its child inherit the original mask. This thread
    // blocks SIGTERM before starting the next run, after the first stops.
    fixture::block_term()?;
    wait_for_path(Path::new("stopping"))?;
    let outcome = Run::new(sh("printf spawned > unexpected-child", &[]), WAIT).run()?;
    assert_interrupted(&outcome);
    assert!(outcome.swept && outcome.stdout.complete && outcome.stderr.complete);
    assert!(outcome.stdout.bytes.is_empty() && outcome.stderr.bytes.is_empty());
    assert!(!Path::new("unexpected-child").exists());
    finish_slow_run(slow)
}

/// Two runs are asked to stop and SIGTERM reaches the process: one run is
/// live, with its stop accepted before the signal, and one has not started.
/// The signal goes first in both.
fn stop_with_signal() -> TestResult {
    fixture::set(Signal::TERM, libc::SIG_DFL)?;
    let slow = start_run(slow_child(), WAIT + WAIT);
    let child = waiting_child("child", Some(["asked", "resume"]), Some("grandchild"));
    let (live, stop) = Run::new(child, DEADLINE).grace(WAIT + WAIT).stoppable();
    let live = thread::spawn(move || live.run());
    fixture::block_term()?;
    // The pid is written whole only once the child's handler is in place.
    read_pid(Path::new("child"))?;
    assert!(stop.stop(), "the live run takes the request");
    // The child got the polite stop, so its run watches no longer and is in
    // its grace until `resume`. Then the signal arrives, and the slow run's
    // child shows that the process holds it.
    wait_for_path(Path::new("asked"))?;
    wait_for_path(Path::new("stopping"))?;
    std::fs::write("resume", b"")?;
    let live = live.join().map_err(|_panic| "the live run panicked")??;
    let (late, stop) = Run::new(sh("printf spawned > unexpected-child", &[]), WAIT).stoppable();
    assert!(stop.stop());
    for finish in [live, late.run()?] {
        match finish {
            Finish::Ended(outcome) => assert_interrupted(&outcome),
            Finish::Stopped(stopped) => return Err(format!("{stopped:?}").into()),
        }
    }
    assert!(!Path::new("unexpected-child").exists());
    finish_slow_run(slow)
}

fn assert_interrupted(outcome: &Outcome) {
    assert!(
        matches!(outcome.end, End::Interrupted(StopSignal::Terminate)),
        "{outcome:?}"
    );
}

fn finish_slow_run(slow: mpsc::Receiver<Result<Outcome, Error>>) -> TestResult {
    std::fs::write("checked", b"")?;
    // After release, the last run sends SIGTERM with the default action.
    let outcome = slow.recv_timeout(WAIT + WAIT)??;
    assert_interrupted(&outcome);
    await_redelivery(&outcome)
}

fn await_redelivery(outcome: &Outcome) -> TestResult {
    // Process-directed delivery can reach another thread. Give the OS time
    // to terminate the helper even if this thread saw the outcome first.
    assert!(matches!(outcome.end, End::Interrupted(_)), "{outcome:?}");
    thread::sleep(WAIT);
    Err(format!("the helper survived redelivery: {outcome:?}").into())
}

fn start_run(command: Command, grace: Duration) -> mpsc::Receiver<Result<Outcome, Error>> {
    let (done, outcome) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = done.send(Run::new(command, DEADLINE).grace(grace).run());
    });
    outcome
}

/// A child that holds on after `SIGTERM`: it writes `stopping`, then waits
/// for `release`.
fn slow_child() -> Command {
    waiting_child("slow", Some(["stopping", "release"]), None)
}

/// A child that waits for a file, during normal execution for `release` or,
/// with `on_term`, in its `SIGTERM` handler: it then writes the first name
/// and waits for the second. It can leave a process in its group, whose pid
/// it writes to `grandchild`. It writes its own pid only after setup.
fn waiting_child(pid_file: &str, on_term: Option<[&str; 2]>, grandchild: Option<&str>) -> Command {
    let mut command = holding_perl(
        &fixture_home(),
        r#"
        use Time::HiRes qw(time);
        sub record {
            my ($name, $text) = @_;
            open(my $file, ">", $name) or die $!;
            print {$file} $text;
            close($file) or die $!;
        }
        sub wait_for {
            my ($name) = @_;
            my $until = time() + 15;
            while (! -e $name) {
                die "release timeout" if time() >= $until;
                exit 1 unless held();
                select(undef, undef, undef, 0.01);
            }
        }
        my ($pid_file, $grandchild, $mark, $release) = @ARGV;
        if ($grandchild) {
            my $pid = fork // die "fork: $!";
            hold(20) unless $pid;
            record($grandchild, "$pid\n");
        }
        if ($mark) {
            $SIG{TERM} = sub {
                record($mark, "");
                wait_for($release);
                exit 0;
            };
        }
        record($pid_file, "$$\n");
        hold(20) if $mark;
        wait_for("release");
        "#,
    );
    pass_leash(&mut command);
    command.args([pid_file, grandchild.unwrap_or_default()]);
    command.args(on_term.iter().flatten());
    command
}

fn stopped_at_deadline() -> TestResult {
    // `hold` waits in the leader itself, so there is no subprocess whose
    // lifetime could conceal a failed SIGCONT.
    let mut command = holding_perl(
        &fixture_home(),
        r#"
        $SIG{TERM} = sub {
            open(my $f, ">", "term") or die $!;
            print {$f} "term";
            close($f) or die $!;
            exit 0;
        };
        open(my $f, ">", "child") or die $!;
        print {$f} "$$\n";
        close($f) or die $!;
        kill "STOP", $$ or die $!;
        hold(20);
        "#,
    );
    pass_leash(&mut command);
    let deadline = Duration::from_secs(2);
    let grace = Duration::from_secs(8);
    let (done, outcome) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let started = Instant::now();
        let result = Run::new(command, deadline).grace(grace).run();
        let _ = done.send((result, started.elapsed()));
    });
    let pid = read_pid(Path::new("child"))?;
    // Observe the stop without consuming it or reaping the leader.
    poll(|| {
        match waitid(
            WaitId::Pid(pid),
            WaitIdOptions::STOPPED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        ) {
            Ok(status) => Ok(status),
            Err(Errno::INTR) => Ok(None),
            Err(error) => Err(error.into()),
        }
    })?;

    let (outcome, elapsed) = outcome.recv_timeout(deadline + grace + WAIT)?;
    let outcome = outcome?;
    assert!(matches!(outcome.end, End::TimedOut), "{outcome:?}");
    assert_eq!(std::fs::read("term")?, b"term");
    assert!(elapsed < deadline + grace, "the grace expired: {elapsed:?}");
    Ok(())
}

fn after_run() -> TestResult {
    let baseline = thread_count()?;
    assert!(
        baseline >= 1,
        "unexpected baseline thread count: {baseline}"
    );
    fixture::set(Signal::USR1, libc::SIG_DFL)?;
    fixture::unblock(Signal::USR1)?;
    let outcome = Run::new(Command::new("/usr/bin/true"), WAIT).run()?;
    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    assert!(outcome.swept, "{outcome:?}");
    assert!(
        !fixture::is_blocked(Signal::USR1)?,
        "Run::run left SIGUSR1 blocked on the caller"
    );
    wait_for_idle_threads(baseline)?;
    fixture::block(Signal::USR1)?;
    kill_process(getpid(), Signal::USR1)?;
    fixture::wait_for(Signal::USR1, WAIT)?;
    Ok(())
}

fn thread_count() -> io::Result<usize> {
    #[cfg(target_os = "linux")]
    {
        Ok(std::fs::read_dir("/proc/self/task")?.count())
    }
    #[cfg(target_os = "macos")]
    {
        fixture::thread_count()
    }
}

fn wait_for_idle_threads(baseline: usize) -> io::Result<()> {
    poll(|| Ok((thread_count()? <= baseline + 1).then_some(())))
}

fn read_pid(path: &Path) -> io::Result<Pid> {
    poll(|| probe_pid(path))
}

fn probe_pid(path: &Path) -> io::Result<Option<Pid>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text
            .strip_suffix('\n')
            .and_then(|text| text.parse().ok())
            .and_then(Pid::from_raw)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn wait_for_path(path: &Path) -> io::Result<()> {
    poll(|| Ok(path.try_exists()?.then_some(())))
}

fn poll<T>(mut probe: impl FnMut() -> io::Result<Option<T>>) -> io::Result<T> {
    poll_for(WAIT, &mut probe)
}

fn poll_for<T>(
    duration: Duration,
    mut probe: impl FnMut() -> io::Result<Option<T>>,
) -> io::Result<T> {
    let until = Instant::now() + duration;
    loop {
        if let Some(value) = probe()? {
            return Ok(value);
        }
        if Instant::now() >= until {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "signal fixture wait",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}
