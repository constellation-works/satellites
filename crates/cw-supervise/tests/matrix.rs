//! A seeded matrix of child behaviors and run settings, through the public
//! API.
//!
//! Each behavior runs twice, with the capture, the caps and the input drawn
//! from the seed. A failure prints the seed and the case; set
//! `CW_SUPERVISE_SEED` to it to draw the same ones again.
//!
//! What holds for every run is checked: it ends in bounded time and enters
//! the grace only at a deadline, its end follows from what the child did,
//! each capture stays within its cap and says what is missing, a swept run
//! leaves no member of the group and no unreaped leader, and a leader that
//! moved to another group is not swept. Held elsewhere: that nothing is
//! signalled after the reap, and when cleanup cannot be verified, by the
//! group's tests; interrupted runs, by the signal tests.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "matrix fixture: reads the seed from this process's environment"
)]

mod support;

use cw_supervise::{Cap, Captured, End, Outcome, Run};
use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process_group};
use std::os::unix::process::ExitStatusExt as _;
use std::time::{Duration, Instant};

use support::{Reaper, TestResult, gone_within};

const SEED: u64 = 0x39106;

/// What a behavior writes to each stream before it does anything else.
const SHORT: usize = 10;

/// What a flooding behavior writes to its stream.
const FLOOD: usize = 100_000;

/// The deadline of a child that never ends by itself.
const SHORT_DEADLINE: Duration = Duration::from_millis(300);

/// The deadline of a child that ends, or writes past a cap, by itself.
const LONG_DEADLINE: Duration = Duration::from_secs(60);

/// The grace after a short deadline.
const GRACE: Duration = Duration::from_millis(200);

/// A grace no run without a deadline stop may spend.
const UNUSED_GRACE: Duration = Duration::from_secs(600);

/// The most a run may take past its deadline and grace: 2 s for the leader,
/// 2 s for the output and the rest for a loaded host.
const SLACK: Duration = Duration::from_secs(20);

/// The child: `perl -e CHILD BEHAVIOR DIR`. It records its own id in
/// `DIR/leader`, and a process it lets escape records its own in
/// `DIR/escaped`. Every process it may leave waits on the reaper.
const CHILD: &str = r#"
    use POSIX ();
    my ($behavior, $dir) = @ARGV;
    $| = 1;
    alarm 40;
    sub record {
        my ($name, $pid) = @_;
        open my $file, ">", "$dir/$name" or die "open: $!";
        print $file $pid;
        close $file;
    }
    record("leader", $$);
    my $out = $behavior eq "flood_stdout" ? 100000 : 10;
    my $err = $behavior eq "flood_stderr" ? 100000 : 10;
    print STDOUT "o" x $out;
    print STDERR "e" x $err;
    if ($behavior eq "exit_nonzero") { exit 3 }
    if ($behavior eq "kill_itself") { kill "TERM", $$; sleep 30 }
    if ($behavior eq "ignore_term") { $SIG{TERM} = "IGNORE"; hold(30) }
    if ($behavior eq "exit_on_term") { $SIG{TERM} = sub { exit 0 }; hold(30) }
    if ($behavior eq "stop_then_continue") {
        my $leader = $$;
        my $member = fork // die "fork: $!";
        if (!$member) {
            close STDOUT;
            close STDERR;
            # A fork does not carry the alarm over. CONT goes to process 0,
            # the sender's own group, which the leader leads: no process id
            # is named, so it reaches no other group, even if the leader is
            # killed and reaped meanwhile. The leader is continued once more
            # at the end, so that it is not left stopped.
            my $until = time + 10;
            while (held() && time < $until && getppid == $leader) {
                select undef, undef, undef, 0.05;
                kill "CONT", 0;
            }
            kill "CONT", 0;
            exit;
        }
        kill "STOP", $$;
    }
    if ($behavior eq "leave_member") {
        my $member = fork // die "fork: $!";
        if (!$member) { hold(10) }
    }
    if ($behavior =~ /^escape/) {
        pipe my $left, my $leaving or die "pipe: $!";
        my $escaped = fork // die "fork: $!";
        if (!$escaped) {
            POSIX::setsid() or die "setsid: $!";
            close $leaving;
            record("escaped", $$);
            alarm 8;
            if ($behavior eq "escape_writing") {
                while (syswrite STDOUT, "o") {
                    exit unless held();
                    select undef, undef, undef, 0.05;
                }
            }
            hold(8);
        }
        close $leaving;
        <$left>;
        select undef, undef, undef, 0.05 until -s "$dir/escaped";
    }
    if ($behavior eq "move_group") {
        setpgrp(0, getpgrp(getppid)) or die "setpgrp: $!";
        print "o" x 100000;
        hold(30);
    }
    if ($behavior eq "close_input") { close STDIN }
    exit 0;
"#;

const BEHAVIORS: [&str; 13] = [
    "exit",
    "exit_nonzero",
    "kill_itself",
    "ignore_term",
    "exit_on_term",
    "stop_then_continue",
    "leave_member",
    "escape_silent",
    "escape_writing",
    "flood_stdout",
    "flood_stderr",
    "close_input",
    "move_group",
];

/// `SplitMix64`.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^= value >> 31;
        usize::try_from(value % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn cap(&mut self) -> Cap {
        let limit = [0, 8, 4096][self.below(3)];
        if self.below(2) == 0 {
            Cap::truncate(limit)
        } else {
            Cap::kill(limit)
        }
    }
}

/// One drawn run.
#[derive(Debug)]
struct Case {
    behavior: &'static str,
    /// Both streams in one log under the first cap, or each under its own.
    combined: bool,
    caps: [Cap; 2],
    input: usize,
}

impl Case {
    fn written(&self, stream: &str) -> usize {
        // The leader that moves floods stdout afterwards, to end the run.
        if self.behavior == stream {
            FLOOD
        } else if self.behavior == "move_group" && stream == "flood_stdout" {
            SHORT + FLOOD
        } else {
            SHORT
        }
    }

    /// What the child writes to each capture, by the capture's cap.
    fn streams(&self) -> Vec<(Cap, usize)> {
        let (out, err) = (self.written("flood_stdout"), self.written("flood_stderr"));
        if self.combined {
            vec![(self.caps[0], out + err)]
        } else {
            vec![(self.caps[0], out), (self.caps[1], err)]
        }
    }

    /// Whether what the child writes passes a killing cap.
    fn overflows(&self) -> bool {
        self.streams()
            .iter()
            .any(|&(cap, written)| cap == Cap::kill(cap.limit()) && written > cap.limit())
    }

    fn hangs(&self) -> bool {
        matches!(self.behavior, "ignore_term" | "exit_on_term")
    }

    fn escapes(&self) -> bool {
        self.behavior.starts_with("escape")
    }

    fn check_end(&self, outcome: &Outcome) -> bool {
        match outcome.end {
            End::OutputLimit => self.overflows(),
            End::TimedOut => self.hangs() && !self.overflows(),
            End::Exited(status) if !self.overflows() => match self.behavior {
                "exit_nonzero" => status.code() == Some(3),
                "kill_itself" => status.signal() == Some(libc::SIGTERM),
                "ignore_term" | "exit_on_term" => false,
                _ => status.success(),
            },
            End::Exited(_) | End::Interrupted(_) => false,
        }
    }

    fn check_capture(&self, captured: &Captured, cap: Cap, written: usize) -> bool {
        let limit = cap.limit();
        let within =
            captured.bytes.len() <= limit && (!captured.truncated || captured.bytes.len() == limit);
        // A stopped child, or one whose writer goes on, may have written
        // less or more than its own share.
        let need_not_be_exact =
            self.overflows() || self.hangs() || self.behavior == "escape_writing";
        let all =
            captured.bytes.len() == written.min(limit) && captured.truncated == (written > limit);
        within && (need_not_be_exact || all)
    }

    fn run(&self) -> TestResult {
        let dir = tempfile::tempdir()?;
        let reaper = Reaper::new(dir.path())?;
        let mut command = reaper.perl(CHILD);
        command.arg(self.behavior).arg(dir.path());
        let timed = self.hangs() && !self.overflows();
        let (deadline, grace) = if timed {
            (SHORT_DEADLINE, GRACE)
        } else {
            (LONG_DEADLINE, UNUSED_GRACE)
        };
        let mut run = Run::new(command, deadline).grace(grace);
        run = if self.combined {
            run.combined(self.caps[0])
        } else {
            run.stdout(self.caps[0]).stderr(self.caps[1])
        };
        if self.input > 0 {
            run = run.stdin(vec![b'i'; self.input]);
        }

        let started = Instant::now();
        let outcome = run.run()?;
        let elapsed = started.elapsed();

        let bound = if timed {
            deadline + grace
        } else {
            Duration::ZERO
        } + SLACK;
        assert!(elapsed < bound, "took {elapsed:?}");
        assert!(self.check_end(&outcome), "{:?}", outcome.end);
        let captures = [&outcome.stdout, &outcome.stderr];
        for (captured, (cap, written)) in captures.into_iter().zip(self.streams()) {
            assert!(
                self.check_capture(captured, cap, written),
                "{cap:?} {outcome:?}"
            );
            // A run stopped by a killing cap may stop the child before the
            // escape, so only the other runs say who holds the pipe.
            if !(self.escapes() && self.overflows()) {
                assert!(captured.complete != self.escapes(), "{outcome:?}");
            }
        }
        if self.combined {
            let empty = &outcome.stderr;
            assert!(empty.bytes.is_empty() && !empty.truncated && empty.complete);
        }
        // No member is refused, so only a leader that moved is unswept.
        let moved = self.behavior == "move_group";
        assert!(outcome.swept != moved, "swept: {outcome:?}");
        // Empty or absent when a short deadline stopped the leader first.
        let recorded = std::fs::read_to_string(dir.path().join("leader")).unwrap_or_default();
        if let Ok(leader) = recorded.parse() {
            let within = Duration::from_secs(5);
            assert!(gone_within(leader, within), "the leader remains");
            assert!(group_gone_within(leader, within), "the group has a member");
        }
        Ok(())
    }
}

/// Reports the seed and the case if a check of it fails.
struct Report<'a>(u64, &'a Case);

impl Drop for Report<'_> {
    #[expect(
        clippy::print_stderr,
        reason = "a failed case must say how to draw it again"
    )]
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("CW_SUPERVISE_SEED={} {:?}", self.0, self.1);
        }
    }
}

/// Whether the group `leader` led is empty within `within`. A killed member
/// may linger briefly as a zombie.
fn group_gone_within(leader: i32, within: Duration) -> bool {
    let Some(group) = Pid::from_raw(leader) else {
        return false;
    };
    let until = Instant::now() + within;
    while test_kill_process_group(group) != Err(Errno::SRCH) {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

#[test]
fn every_drawn_run_ends_within_its_bounds() -> TestResult {
    let seed = match std::env::var("CW_SUPERVISE_SEED") {
        Ok(text) => text.parse()?,
        Err(_) => SEED,
    };
    let mut draw = Draw(seed);
    for round in 0..2 * BEHAVIORS.len() {
        let mut case = Case {
            behavior: BEHAVIORS[round % BEHAVIORS.len()],
            combined: draw.below(2) == 0,
            caps: [draw.cap(), draw.cap()],
            input: [0, 16, 1 << 20][draw.below(3)],
        };
        // Only output written after the move may stop this run.
        if case.behavior == "move_group" {
            case.caps = [Cap::kill(4096), Cap::truncate(4096)];
        }
        let report = Report(seed, &case);
        case.run()
            .map_err(|error| format!("seed {seed}, {case:?}: {error}"))?;
        drop(report);
    }
    Ok(())
}
