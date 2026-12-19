//! The ancestry walk against live processes.

#![expect(
    clippy::disallowed_methods,
    reason = "the tests start a real sibling process to walk from"
)]

use std::process::{Child, Command, Stdio};

use crate::broker::peer::descends_from;
use crate::process::{StartKey, start_key};

/// A process that lives until the fixture is dropped.
pub(super) struct Sleeper(Child);

impl Sleeper {
    pub(super) fn spawn() -> Self {
        Self(
            Command::new("/bin/sleep")
                .arg("30")
                .stdin(Stdio::null())
                .spawn()
                .expect("spawn sleep"),
        )
    }

    pub(super) fn key(&self) -> StartKey {
        start_key(self.0.id()).expect("sleeper start key")
    }
}

impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn own_key() -> StartKey {
    start_key(std::process::id()).expect("own start key")
}

#[test]
fn a_process_descends_from_itself_and_from_its_parent() {
    let child = Sleeper::spawn();

    assert_eq!(descends_from(std::process::id(), own_key()), Ok(()));
    assert_eq!(descends_from(child.key().pid, own_key()), Ok(()));
}

#[test]
fn a_process_that_does_not_descend_from_the_anchor_is_refused() {
    let sibling = Sleeper::spawn();

    let refusal = descends_from(std::process::id(), sibling.key()).expect_err("not a descendant");

    assert!(refusal.contains("does not descend"), "{refusal}");
}

#[test]
fn an_anchor_whose_pid_was_reused_is_refused() {
    let mut stale = own_key();
    stale.start = stale.start.saturating_sub(1);

    let refusal = descends_from(std::process::id(), stale).expect_err("recycled anchor pid");

    assert!(refusal.contains("ended"), "{refusal}");
}

#[test]
fn a_process_that_has_exited_is_refused() {
    let mut gone = Sleeper::spawn();
    let pid = gone.0.id();
    gone.0.kill().expect("kill");
    gone.0.wait().expect("reap");

    let refusal = descends_from(pid, own_key()).expect_err("exited peer");

    assert_eq!(refusal, "peer exited");
}
