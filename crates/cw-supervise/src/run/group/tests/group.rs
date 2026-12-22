//! Inject missing kernel reports and unavailable signals without host load.

use rustix::io::Errno;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, waitid};
use std::cell::Cell;
use std::io;
use std::os::unix::process::CommandExt as _;
use std::process::{ChildStdin, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::run::group::{Group, Reservation};
use crate::{Error, Run};

thread_local! {
    // The first three slots belong to the tests that count places: two to the
    // capacity test, including its Run calls, and one to the release test.
    pub(in crate::run::group) static RANGE: Cell<(usize, usize)> = const { Cell::new((3, 64)) };
}

const LIMIT: Duration = Duration::from_secs(5);

// `/bin/true` is absent on macOS; this path exists on both Linux and macOS.
const TRUE: &str = "/usr/bin/true";

#[cfg(target_os = "macos")]
#[test]
fn a_refused_group_signal_with_a_live_descendant_is_unswept() -> io::Result<()> {
    let mut group = fixture("/bin/sh", &["-c", "/bin/sleep 30 & exit 0"])?;
    assert!(group.wait_for_leader(Instant::now() + LIMIT));
    group.refuse_kill = true;

    let until = Instant::now() + Duration::from_millis(100);
    assert!(!group.group_cleared(Err(Errno::PERM), true, until));

    // The guard ends the descendant on drop.
    group.refuse_kill = false;
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_member_no_signal_has_reached_is_ended_before_swept() -> io::Result<()> {
    let mut group = fixture("/bin/sh", &["-c", "/bin/sleep 30 & exit 0"])?;
    assert!(group.wait_for_leader(Instant::now() + LIMIT));

    assert!(group.group_cleared(Ok(()), true, Instant::now() + LIMIT));
    Ok(())
}

#[cfg(target_os = "macos")]
#[test]
fn a_leader_still_exiting_at_the_signal_is_waited_for() -> io::Result<()> {
    // Still running when the check starts, and gone soon after.
    let mut group = fixture("/bin/sleep", &["0.3"])?;

    assert!(group.group_cleared(Err(Errno::PERM), false, Instant::now() + LIMIT));
    Ok(())
}

#[test]
fn a_stopped_leader_has_not_exited() -> io::Result<()> {
    let mut group = fixture("/bin/sh", &["-c", "kill -STOP $$; exit 0"])?;
    let leader = pid(&group)?;
    await_stop(leader)?;

    assert!(!group.leader_exited());

    assert_eq!(group.signal(Signal::KILL), Ok(()));
    assert!(group.wait_for_leader(Instant::now() + LIMIT));
    Ok(())
}

fn await_stop(pid: Pid) -> io::Result<()> {
    let until = Instant::now() + LIMIT;
    let options = WaitIdOptions::STOPPED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    while waitid(WaitId::Pid(pid), options)?.is_none() {
        if Instant::now() >= until {
            return Err(io::Error::other("the leader did not stop"));
        }
        thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[expect(
    clippy::disallowed_methods,
    reason = "the Group guard owns the bounded fixture"
)]
fn fixture(program: &str, args: &[&str]) -> io::Result<Group> {
    let reservation = Reservation::new()?;
    let child = Command::new(program)
        .args(args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    Ok(Group::new(child, reservation))
}

fn pid(group: &Group) -> io::Result<Pid> {
    group
        .child
        .as_ref()
        .map(Pid::from_child)
        .ok_or_else(|| io::Error::other("missing child"))
}

#[test]
fn missed_exit_still_collects_waitable_leader() -> io::Result<()> {
    let mut group = fixture(TRUE, &[])?;
    let pid = pid(&group)?;
    assert!(group.wait_for_leader(Instant::now() + LIMIT));
    group.miss_exit = true;
    let result = group.reap();
    assert_eq!(group.signal(Signal::TERM), Err(Errno::CHILD));
    assert!(group.reap().is_none());
    drop(group);

    // Also clean up the zombie if the regression returns.
    let remaining = waitid(
        WaitId::Pid(pid),
        WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
    );
    assert!(matches!(remaining, Err(Errno::CHILD)), "{remaining:?}");
    assert!(
        matches!(result.and_then(|reaped| reaped.status), Some(Ok(status)) if status.success())
    );
    Ok(())
}

#[test]
fn a_collected_leader_frees_its_place_while_the_group_is_held() -> io::Result<()> {
    RANGE.set((2, 3));
    let mut group = fixture(TRUE, &[])?;
    assert!(group.wait_for_leader(Instant::now() + LIMIT));
    assert!(group.reap().is_some_and(|result| result.swept));

    // The guard still exists, as it does while a run drains its output.
    let next = Reservation::new();
    assert!(next.is_ok(), "the one place is still taken");
    drop(group);
    Ok(())
}

#[test]
fn external_collection_disarms_signals() -> io::Result<()> {
    let mut group = fixture(TRUE, &[])?;
    assert!(group.wait_for_leader(Instant::now() + LIMIT));
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG;
    assert!(waitid(WaitId::Pid(pid(&group)?), options)?.is_some());
    assert!(group.leader_exited());
    assert_eq!(group.signal(Signal::TERM), Err(Errno::CHILD));
    assert!(group.reap().is_some_and(|result| !result.swept));
    Ok(())
}

fn pending() -> io::Result<(Group, ChildStdin)> {
    // Closing the writer releases the child even on panic. The alarm also
    // bounds the fixture if the writer leaks.
    let mut group = fixture("perl", &["-e", "alarm 15; scalar <STDIN>"])?;
    let writer = group
        .child_mut()
        .and_then(|child| child.stdin.take())
        .ok_or_else(|| io::Error::other("missing input pipe"))?;
    group.deny_kill = true;
    group.miss_exit = true;
    Ok((group, writer))
}

fn await_collection(pid: Pid) -> io::Result<()> {
    let until = Instant::now() + LIMIT;
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    loop {
        match waitid(WaitId::Pid(pid), options) {
            Err(Errno::CHILD) => return Ok(()),
            Err(error) => return Err(error.into()),
            Ok(_) if Instant::now() >= until => {
                let _ = waitid(
                    WaitId::Pid(pid),
                    WaitIdOptions::EXITED | WaitIdOptions::NOHANG,
                );
                return Err(io::Error::other("collector missed exit"));
            }
            Ok(_) => thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[test]
fn stalled_leader_keeps_capacity_without_blocking_other_exits() -> io::Result<()> {
    RANGE.set((0, 2));
    let (mut first, release_first) = pending()?;
    let first_pid = pid(&first)?;
    let started = Instant::now();
    assert!(
        first
            .reap()
            .is_some_and(|result| !result.swept && result.status.is_none())
    );
    assert_eq!(first.signal(Signal::KILL), Err(Errno::CHILD));
    drop(first);

    let (second, release_second) = pending()?;
    let second_pid = pid(&second)?;
    fn fail_setup(_group: Group) -> io::Result<()> {
        Err(io::Error::other("injected setup failure"))
    }
    assert!(fail_setup(second).is_err());
    let run = || Run::new(Command::new(TRUE), LIMIT).run();
    assert!(matches!(run(), Err(Error::Spawn { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock));
    assert!(started.elapsed() < LIMIT);

    drop(release_second);
    await_collection(second_pid)?;
    // The kernel can report ECHILD just before the worker frees its slot.
    let until = Instant::now() + LIMIT;
    loop {
        match run() {
            Err(Error::Spawn { source, .. })
                if source.kind() == io::ErrorKind::WouldBlock && Instant::now() < until =>
            {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(outcome) if outcome.swept => break,
            result => panic!("capacity did not recover: {result:?}"),
        }
    }
    drop(release_first);
    await_collection(first_pid)
}

#[test]
fn unwind_transfers_the_pending_leader() -> io::Result<()> {
    let (group, release) = pending()?;
    let leader = pid(&group)?;
    let result = std::panic::catch_unwind(move || {
        let _guard = group;
        panic!("injected panic after spawn");
    });
    assert!(result.is_err());
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    assert!(waitid(WaitId::Pid(leader), options)?.is_none());
    drop(release);
    await_collection(leader)
}
