//! Shared by the run tests: shell and perl fixtures, and a [`Reaper`] that
//! ends the processes they leave, so a failed assertion leaves none behind.
//!
//! A test cannot know whether a process id it was told of is still the same
//! process, so nothing here signals one. A fixture process instead waits on
//! the reaper's leash, a file the reaper keeps locked, and ends when the
//! reaper is dropped. [`Reaper::sh`] and the perl fixtures have
//! `hold SECONDS`, a sleep the reaper cuts short; perl also has `held()`,
//! for a loop.
//!
//! A leash fixture's environment is cleared. `HOME` is a private temporary
//! directory and `PATH` is [`FIXTURE_PATH`], so a variable of the caller,
//! including `PERL5OPT`, cannot reach the fixture.

#![allow(dead_code, reason = "each test binary uses part of it")]
#![expect(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "support helper: reads a file a child wrote, and locks and removes the leash its \
        fixtures wait on"
)]

use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};
use std::fs::File;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

/// The variable that names the leash to a fixture process.
pub const LEASH: &str = "CW_SUPERVISE_TEST_LEASH";

/// `PATH` of a leash fixture: the system directories, never the caller's.
pub const FIXTURE_PATH: &str = "/usr/bin:/bin";

/// `held()` and `hold($seconds)`. A process that finds no leash is not held.
/// `hold` looks again every 10 ms rather than block in `flock`, so a signal
/// handler of the fixture's runs when its signal arrives. It holds no single
/// quote, so a shell can pass it in a pair of them.
const PERL_LEASH: &str = r"
    use Fcntl ();
    sub leash {
        open my $leash, q(<), $ENV{CW_SUPERVISE_TEST_LEASH} or return;
        return $leash;
    }
    sub released { return flock $_[0], Fcntl::LOCK_SH() | Fcntl::LOCK_NB() }
    sub held { my $leash = leash(); return $leash && !released($leash) }
    sub hold {
        alarm shift;
        my $leash = leash() or exit 1;
        select undef, undef, undef, 0.01 until released($leash);
        exit 0;
    }
";

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Ends, on drop, every fixture process that waits on its leash, whether the
/// test passed, returned early or panicked. It keeps no process id and sends
/// no signal: only a process that was given the leash can be ended by it.
/// Declare it after the temporary directory of its leash, so it drops first.
pub struct Reaper {
    home: tempfile::TempDir,
    path: PathBuf,
    lock: File,
}

impl Reaper {
    /// A reaper whose leash is a new file in `dir`. Its fixtures' `HOME` is a
    /// private directory created there too.
    pub fn new(dir: &Path) -> io::Result<Self> {
        let path = leash_in(dir);
        let home = private_home(dir)?;
        let lock = File::create_new(&path)?;
        lock.lock()?;
        Ok(Self { home, path, lock })
    }

    /// The private directory this reaper passes to its fixtures as `HOME`.
    pub fn home(&self) -> &Path {
        self.home.path()
    }

    /// [`holding_sh`] with this reaper's leash and private home.
    pub fn sh(&self, script: &str, args: &[&str]) -> Command {
        let mut command = holding_sh(self.home.path(), script, args);
        command.env(LEASH, &self.path);
        command
    }

    /// [`holding_perl`] with this reaper's leash and private home.
    pub fn perl(&self, script: &str) -> Command {
        let mut command = holding_perl(self.home.path(), script);
        command.env(LEASH, &self.path);
        command
    }
}

impl Drop for Reaper {
    fn drop(&mut self) {
        // Removed first, so a process that starts late finds no leash; then
        // unlocked, so one that waits goes on.
        let _ = std::fs::remove_file(&self.path);
        let _ = self.lock.unlock();
    }
}

/// Where the reaper of `dir` keeps its leash.
pub fn leash_in(dir: &Path) -> PathBuf {
    dir.join("leash")
}

/// `/bin/sh -c <script>`, with any further words as `$1`, `$2`, ….
pub fn sh(script: &str, args: &[&str]) -> Command {
    let mut command = Command::new("/bin/sh");
    command.arg("-c").arg(script).arg("sh").args(args);
    command
}

/// [`sh`] with `hold SECONDS`, which replaces the shell, or the background
/// job, it is called in. The child environment is cleared: `HOME` is `home`
/// and `PATH` is [`FIXTURE_PATH`]. The caller sets [`LEASH`] when the script
/// waits on one.
pub fn holding_sh(home: &Path, script: &str, args: &[&str]) -> Command {
    let hold = format!("hold() {{ exec /usr/bin/perl -e '{PERL_LEASH} hold(shift)' \"$1\"; }}");
    let mut command = sh(&format!("{hold}\n{script}"), args);
    private_env(&mut command, home);
    command
}

/// `perl -e <script>` with `held()` and `hold($seconds)`. Further words become
/// `@ARGV`. The child environment is cleared: `HOME` is `home` and `PATH` is
/// [`FIXTURE_PATH`]. The caller sets [`LEASH`] when the script waits on one.
pub fn holding_perl(home: &Path, script: &str) -> Command {
    let mut command = Command::new("/usr/bin/perl");
    command.arg("-e").arg(format!("{PERL_LEASH}\n{script}"));
    private_env(&mut command, home);
    command
}

/// A `0700` directory under `dir`. That mode has no group or other bit, so
/// the hostile-environment umask of `0002` does not widen it.
fn private_home(dir: &Path) -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(dir)
}

/// Clears `command`'s environment and sets the fixture's own `HOME` and `PATH`.
fn private_env(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", FIXTURE_PATH);
}

/// The process ids printed one per line in `text`.
pub fn pids(text: &[u8]) -> Vec<i32> {
    String::from_utf8_lossy(text)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

/// Whether `pid` is gone within `within`. This only asks, and signals nothing.
/// A killed descendant is reparented and reaped by init, so it may linger
/// briefly as a zombie.
pub fn gone_within(pid: i32, within: Duration) -> bool {
    let Some(pid) = Pid::from_raw(pid) else {
        return true;
    };
    let until = Instant::now() + within;
    loop {
        if test_kill_process(pid) == Err(Errno::SRCH) {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The bytes of `path`, once it is there. Gives up after 10 s, or when `live`
/// says that the run which should write it has ended. A writer of more than
/// an empty mark writes under another name and renames, so the file is never
/// read half written.
pub fn written(path: &Path, live: impl Fn() -> bool) -> io::Result<Vec<u8>> {
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let running = live();
        match std::fs::read(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            read => return read,
        }
        if !running || Instant::now() >= until {
            return Err(io::Error::other(format!("{path:?} was not written")));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
