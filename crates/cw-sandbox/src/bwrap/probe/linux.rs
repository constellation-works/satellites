//! The trial itself: pick a wrapper, then run it.

use cw_supervise::{Cap, End, Run};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use super::{Probe, select};
use crate::bwrap::root;
use crate::bwrap::wrapper::{WRAPPER, Wrapper};

/// Namespace setup and a help page answer in milliseconds. A trial
/// still running after this is a wedged wrapper, which is not usable
/// either.
const DEADLINE: Duration = Duration::from_secs(10);

/// A trial reads a help page at most, and its error output names a
/// failed mount.
const OUTPUT_CAP: usize = 256 * 1024;

struct Ran {
    success: bool,
    stdout: String,
    stderr: String,
}

pub(super) fn probe(candidate: Option<&Path>, identity: Option<(u32, u32)>) -> Probe {
    let host = is_executable_file(Path::new(WRAPPER))
        .then(|| advertises_descriptor_binds(Path::new(WRAPPER), identity));
    let wrapper = match select(host, candidate, |path| {
        path.symlink_metadata().ok()?;
        Some(match Wrapper::Candidate(path.to_path_buf()).verified() {
            Ok(_) => advertises_descriptor_binds(path, identity),
            Err(error) => Err(error.to_string()),
        })
    }) {
        Ok(wrapper) => wrapper,
        Err(outcome) => return outcome,
    };
    let failed = |detail: String| Probe::Failed {
        wrapper: wrapper.clone(),
        detail,
    };
    let args = match root::host_readonly() {
        Ok((args, _)) => args,
        Err(error) => return failed(format!("the trial could not be written: {error}")),
    };
    let mut trial = command(wrapper.path(), identity);
    trial.args(&args).arg("--").arg("/bin/true");
    match run(trial) {
        Ok(ran) if ran.success => Probe::Applied {
            version: version(wrapper.path(), identity),
            wrapper,
        },
        Ok(ran) => {
            let detail = ran.stderr.trim();
            failed(format!(
                "the trial failed{}{detail}",
                if detail.is_empty() { "" } else { ": " }
            ))
        }
        Err(detail) => failed(format!("the trial could not be run: {detail}")),
    }
}

fn advertises_descriptor_binds(path: &Path, identity: Option<(u32, u32)>) -> Result<bool, String> {
    let mut help = command(path, identity);
    help.arg("--help");
    let ran = run(help).map_err(|detail| {
        format!(
            "Bubblewrap at {} could not be asked for its options: {detail}",
            path.display()
        )
    })?;
    Ok(ran.success && ran.stdout.contains("--bind-fd") && ran.stdout.contains("--ro-bind-fd"))
}

/// `bubblewrap 0.12.0` gives `0.12.0`.
fn version(path: &Path, identity: Option<(u32, u32)>) -> Option<String> {
    let mut command = command(path, identity);
    command.arg("--version");
    let ran = run(command).ok().filter(|ran| ran.success)?;
    ran.stdout.split_whitespace().last().map(str::to_owned)
}

fn command(path: &Path, identity: Option<(u32, u32)>) -> Command {
    use std::os::unix::process::CommandExt as _;

    let mut command = Command::new(path);
    command.env_clear();
    if let Some((uid, gid)) = identity {
        // `Command::uid` and `gid` leave the supplementary groups in
        // place. All three are changed here, in the child.
        // SAFETY: the hook makes three async-signal-safe system calls
        // on values it owns and allocates nothing.
        unsafe {
            command.pre_exec(move || {
                if libc::setgroups(0, std::ptr::null()) != 0
                    || libc::setgid(gid) != 0
                    || libc::setuid(uid) != 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command
}

fn run(command: Command) -> Result<Ran, String> {
    let outcome = Run::new(command, DEADLINE)
        .stdout(Cap::truncate(OUTPUT_CAP))
        .stderr(Cap::truncate(OUTPUT_CAP))
        .run()
        .map_err(|error| error.to_string())?;
    match outcome.end {
        End::Exited(status) => Ok(Ran {
            success: status.success(),
            stdout: String::from_utf8_lossy(&outcome.stdout.bytes).into_owned(),
            stderr: String::from_utf8_lossy(&outcome.stderr.bytes).into_owned(),
        }),
        End::TimedOut => Err("its deadline passed".to_owned()),
        End::OutputLimit => Err("it wrote more than its output cap".to_owned()),
        End::Interrupted(signal) => Err(format!("it was interrupted: {signal:?}")),
    }
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    path.metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}
