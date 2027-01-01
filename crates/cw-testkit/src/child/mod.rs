//! The child command built from a cleared environment.

use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::Command;

/// What separates `PATH` entries.
pub(crate) const PATH_SEPARATOR: &str = if cfg!(windows) { ";" } else { ":" };

/// The system's standard program directories, after the temp root's `bin/`
/// on a child's `PATH`, so a test can still run `sh`, `env` or `git`.
#[cfg(unix)]
const SYSTEM_PATH: &[&str] = &["/usr/bin", "/bin"];

#[cfg(not(unix))]
const SYSTEM_PATH: &[&str] = &[];

/// Values used to build the isolated child environment.
pub(crate) struct LaunchPaths<'a> {
    pub(crate) working_dir: &'a Path,
    pub(crate) home: &'a Path,
    pub(crate) bin: &'a Path,
    pub(crate) root_var: &'a str,
    pub(crate) app_root: &'a Path,
    pub(crate) git_ceiling: &'a Path,
}

/// `program` with a cleared environment and the supplied launch paths.
pub(crate) fn isolated(program: &OsStr, paths: LaunchPaths<'_>) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(paths.working_dir)
        .env_clear()
        .env("HOME", paths.home)
        .env("PATH", path_value(paths.bin))
        .env(paths.root_var, paths.app_root)
        .env("GIT_CEILING_DIRECTORIES", paths.git_ceiling);
    cmd
}

fn path_value(bin: &Path) -> OsString {
    let mut value = bin.as_os_str().to_os_string();
    for dir in SYSTEM_PATH {
        value.push(PATH_SEPARATOR);
        value.push(dir);
    }
    value
}
