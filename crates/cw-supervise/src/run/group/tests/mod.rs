//! Check the Darwin sweep decision with a real process group.

use rustix::io::Errno;
use std::io;
use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::Group;

#[test]
#[expect(
    clippy::disallowed_methods,
    reason = "the Group guard owns the test child"
)]
fn a_refused_group_signal_with_a_live_descendant_is_unswept() -> io::Result<()> {
    let child = Command::new("/bin/sh")
        .args(["-c", "/bin/sleep 30 & exit 0"])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let mut group = Group::new(child);
    assert!(group.wait_for_leader(Instant::now() + Duration::from_secs(5)));

    // Inject only the refusal. Probe the actual group while the leader
    // is still unreaped. The guard can signal the group on drop.
    assert!(!group.sweep_succeeded(Err(Errno::PERM), true));
    Ok(())
}
