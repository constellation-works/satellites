//! The process group, the deadline and the sweep, through the public API.
//!
//! Every run has an explicit deadline, and every process a fixture leaves
//! waits on a [`Reaper`], so a failed assertion leaves none behind.

#![cfg(any(target_os = "linux", target_os = "macos"))]

mod support;

use cw_supervise::{Cap, End, Error, Run};
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use support::{Reaper, TestResult, gone_within, pids, sh, written};

/// How long a killed descendant may take to be reaped by init.
const REAPED_WITHIN: Duration = Duration::from_secs(2);

/// How long a held process is watched for ending though nothing released it.
const STAYS: Duration = Duration::from_millis(200);

#[test]
fn dropping_the_reaper_ends_what_it_holds_also_on_an_unwind() -> TestResult {
    for unwinds in [false, true] {
        let scratch = tempfile::tempdir()?;
        let ready = scratch.path().join("ready");
        let reaper = Reaper::new(scratch.path())?;
        // It writes its pid only once it has found the leash held.
        let mut command = reaper.perl(
            r#"
            die "not held" unless held();
            open my $mark, ">", "$ARGV[0].new" or die "open: $!";
            print $mark "$$\n";
            close $mark;
            rename "$ARGV[0].new", $ARGV[0] or die "rename: $!";
            hold(20);
            "#,
        );
        command.arg(&ready);
        let late = reaper.sh("hold 20", &[]);
        let run = thread::spawn(move || Run::new(command, Duration::from_secs(10)).run());
        let ids = pids(&written(&ready, || !run.is_finished())?);
        let [held] = ids.as_slice() else {
            return Err(format!("expected one pid: {ids:?}").into());
        };
        assert!(!gone_within(*held, STAYS), "it ended while held");

        if unwinds {
            let unwound = catch_unwind(AssertUnwindSafe(move || {
                let _reaper = reaper;
                resume_unwind(Box::new(()));
            }));
            assert!(unwound.is_err());
        } else {
            drop(reaper);
        }

        let outcome = run.join().map_err(|_panic| "the run panicked")??;
        assert!(
            matches!(outcome.end, End::Exited(status) if status.success()),
            "released, not stopped at the deadline: {outcome:?}"
        );
        // One that starts after the drop finds no leash and ends.
        let outcome = Run::new(late, Duration::from_secs(10)).run()?;
        assert!(
            matches!(outcome.end, End::Exited(status) if status.code() == Some(1)),
            "{outcome:?}"
        );
    }
    Ok(())
}

#[test]
fn a_leader_that_moved_to_another_group_is_reported_unswept() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let reaper = Reaper::new(scratch.path())?;
    // The leader leaves a member in its group, moves itself to this
    // process's group, and only then writes past the cap that stops the run.
    let script = r#"
        use POSIX ();
        $| = 1;
        alarm 30;
        my $member = fork // die "fork: $!";
        if (!$member) { close STDOUT; close STDERR; hold(30) }
        setpgrp(0, getpgrp(getppid())) or die "setpgrp: $!";
        print "x" x 200;
        hold(30);
    "#;
    let outcome = Run::new(reaper.perl(script), Duration::from_secs(60))
        .stdout(Cap::kill(64))
        .run()?;

    assert!(matches!(outcome.end, End::OutputLimit), "{outcome:?}");
    assert!(!outcome.swept, "{outcome:?}");
    Ok(())
}

#[test]
fn a_kill_capped_pipe_is_closed_once_the_run_has_returned() -> TestResult {
    let dir = tempfile::tempdir()?;
    let reaper = Reaper::new(dir.path())?;
    let closed = dir.path().join("closed");
    // A process that left the group keeps writing to stdout until the write
    // fails, then says so. The leader exits once it has left.
    let script = r#"
        use POSIX ();
        $| = 1;
        alarm 30;
        pipe my $left, my $leaving or die "pipe: $!";
        my $writer = fork // die "fork: $!";
        if (!$writer) {
            alarm 30;
            POSIX::setsid() or die "setsid: $!";
            $SIG{PIPE} = "IGNORE";
            close $leaving;
            close STDERR;
            while (syswrite STDOUT, "x") {
                exit unless held();
                select undef, undef, undef, 0.05;
            }
            open my $mark, ">", $ARGV[0] or die "open: $!";
            exit;
        }
        close $leaving;
        <$left>;
    "#;
    let mut command = reaper.perl(script);
    command.arg(&closed);
    let outcome = Run::new(command, Duration::from_secs(60))
        .stdout(Cap::kill(1 << 20))
        .run()?;

    assert!(!outcome.stdout.complete, "{outcome:?}");
    let until = Instant::now() + Duration::from_secs(10);
    while !closed.exists() {
        assert!(Instant::now() < until, "the pipe stayed open");
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn a_clean_exit_without_descendants_is_reported_swept() -> TestResult {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "exit 0"]).env_clear();
    let outcome = Run::new(command, Duration::from_secs(10)).run()?;

    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    assert!(outcome.swept, "{outcome:?}");
    Ok(())
}

#[test]
fn the_child_leads_its_own_group_when_the_caller_set_nothing() -> TestResult {
    // Neither a process group nor any stdio is set on this command. `cat`
    // ends at once only if stdin was set to end of file.
    let command = sh("cat; echo $$; ps -o pgid= -p $$", &[]);
    let outcome = Run::new(command, Duration::from_secs(10)).run()?;

    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    let ids = pids(&outcome.stdout.bytes);
    assert_eq!(ids.len(), 2, "pid and pgid: {outcome:?}");
    assert_eq!(ids.first(), ids.get(1), "the child is its own group leader");
    assert!(outcome.stdout.complete && outcome.stderr.complete);
    Ok(())
}

#[test]
fn children_that_ignore_sigterm_are_killed_after_the_grace() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let reaper = Reaper::new(scratch.path())?;
    // An ignored signal stays ignored across fork and exec, so the
    // background process ignores SIGTERM too.
    let command = reaper.sh(
        "trap '' TERM; hold 30 & echo $!; echo $$; echo started >&2; wait",
        &[],
    );
    let (deadline, grace) = (Duration::from_millis(500), Duration::from_millis(300));
    let started = Instant::now();
    let outcome = Run::new(command, deadline).grace(grace).run()?;
    let elapsed = started.elapsed();
    let ids = pids(&outcome.stdout.bytes);

    assert!(matches!(outcome.end, End::TimedOut), "{outcome:?}");
    assert!(outcome.swept, "{outcome:?}");
    assert!(outcome.stdout.complete && outcome.stderr.complete);
    assert_eq!(ids.len(), 2, "grandchild and child pids: {outcome:?}");
    assert_eq!(outcome.stderr.bytes, b"started\n", "the output is kept");
    assert!(
        elapsed >= deadline + grace,
        "the whole grace was given: {elapsed:?}"
    );
    assert!(
        elapsed < deadline + grace + Duration::from_secs(2),
        "{elapsed:?}"
    );
    for pid in ids {
        assert!(gone_within(pid, REAPED_WITHIN), "{pid} survived the sweep");
    }
    Ok(())
}

#[test]
fn a_background_grandchild_is_swept_after_a_clean_exit() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let reaper = Reaper::new(scratch.path())?;
    let command = reaper.sh("hold 30 >/dev/null 2>&1 & echo $!", &[]);
    let outcome = Run::new(command, Duration::from_secs(10)).run()?;
    let ids = pids(&outcome.stdout.bytes);

    assert!(
        matches!(outcome.end, End::Exited(status) if status.success()),
        "{outcome:?}"
    );
    let [grandchild] = ids.as_slice() else {
        return Err(format!("expected one pid: {outcome:?}").into());
    };
    assert!(
        gone_within(*grandchild, REAPED_WITHIN),
        "the grandchild survived"
    );
    Ok(())
}

#[test]
fn a_pipe_held_outside_the_group_is_incomplete_with_the_real_status() -> TestResult {
    let scratch = tempfile::tempdir()?;
    let reaper = Reaper::new(scratch.path())?;
    // perl forks a process that leaves the group with setsid and keeps the
    // inherited stdout and stderr open. The leader waits on a pipe until it
    // has, then exits 3.
    let script = r#"
        use POSIX ();
        pipe(my $r, my $w) or die "pipe: $!";
        my $pid = fork() // die "fork: $!";
        if ($pid == 0) {
            close $r;
            POSIX::setsid() or die "setsid: $!";
            syswrite $w, "x";
            close $w;
            hold(30);
        }
        close $w;
        sysread $r, my $ready, 1;
        print "before\n";
        exit 3;
    "#;
    let command = reaper.perl(script);
    let started = Instant::now();
    let outcome = Run::new(command, Duration::from_secs(20)).run()?;
    let elapsed = started.elapsed();

    assert!(
        matches!(outcome.end, End::Exited(status) if status.code() == Some(3)),
        "the real exit status is kept: {outcome:?}"
    );
    assert_eq!(outcome.stdout.bytes, b"before\n", "what was read is kept");
    assert!(!outcome.stdout.complete, "a held pipe is not complete");
    assert!(!outcome.stderr.complete, "a held pipe is not complete");
    assert!(
        elapsed < Duration::from_secs(6),
        "bounded by the drain wait: {elapsed:?}"
    );
    Ok(())
}

#[test]
fn a_leader_the_group_signal_cannot_reach_is_reported_unswept() -> TestResult {
    // The leader moves itself into this test process's group, so its own
    // group is empty and the group signals fail. The run must still end,
    // bounded, and say the cleanup was not verified. The run kills and reaps
    // the leader by its id. If the run fails, the leader's own short sleep
    // bounds it.
    let script = r#"
        setpgrp(0, getpgrp(getppid())) or die "setpgrp: $!";
        $| = 1;
        print "$$\n";
        sleep 10;
    "#;
    let mut command = Command::new("perl");
    command.arg("-e").arg(script);
    let started = Instant::now();
    let outcome = Run::new(command, Duration::from_millis(500))
        .grace(Duration::from_millis(100))
        .run()?;
    let elapsed = started.elapsed();
    let ids = pids(&outcome.stdout.bytes);

    assert!(matches!(outcome.end, End::TimedOut), "{outcome:?}");
    assert_eq!(ids.len(), 1, "the leader's pid: {outcome:?}");
    assert!(!outcome.swept, "the group signal failed: {outcome:?}");
    assert!(elapsed < Duration::from_secs(5), "bounded: {elapsed:?}");
    Ok(())
}

#[test]
fn a_missing_program_is_a_spawn_error_with_not_found() {
    let program = "cw-supervise-test-no-such-program";
    let result = Run::new(Command::new(program), Duration::from_secs(5)).run();

    let Err(error) = result else {
        panic!("a missing program ran: {result:?}");
    };
    match error {
        Error::Spawn {
            program: named,
            source,
        } => {
            assert_eq!(named, program);
            assert_eq!(source.kind(), std::io::ErrorKind::NotFound);
        }
        Error::Unsupported => panic!("unix is supported"),
    }
}
