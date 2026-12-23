//! The sealed and operator environments for Git children.

use cw_supervise::env::Allow;
use std::ffi::{OsStr, OsString};
use std::process::Command;

use crate::call::PathMode;

// Git's rev-parse --local-env-vars list, plus the ref namespace.
const REPOSITORY_VARS: [&str; 16] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
];

const PATHSPEC_VARS: [&str; 4] = [
    "GIT_LITERAL_PATHSPECS",
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

pub(crate) enum Profile {
    Sealed(Option<OsString>),
    Operator(Vec<(OsString, OsString)>),
}

impl Profile {
    pub(crate) fn apply(&self, command: &mut Command, paths: PathMode) {
        match self {
            Self::Sealed(path) => {
                let vars = path
                    .iter()
                    .map(|value| (OsString::from("PATH"), value.clone()));
                Allow::names(["PATH"]).apply_from(command, vars);
                command.envs([
                    ("GIT_CONFIG_NOSYSTEM", "1"),
                    ("GIT_ATTR_NOSYSTEM", "1"),
                    ("GIT_CONFIG_GLOBAL", "/dev/null"),
                    ("GIT_NO_REPLACE_OBJECTS", "1"),
                    ("GIT_NO_LAZY_FETCH", "1"),
                    // A per-protocol repository setting overrides protocol.allow.
                    ("GIT_ALLOW_PROTOCOL", ""),
                    ("LC_ALL", "C"),
                ]);
                command.args([
                    "-c",
                    "core.hooksPath=/dev/null",
                    "-c",
                    "core.fsmonitor=false",
                    "-c",
                    "protocol.allow=never",
                    "-c",
                    "log.showSignature=false",
                ]);
            }
            Self::Operator(vars) => {
                command.env_clear();
                command.envs(
                    vars.iter()
                        .filter(|(name, _)| passes(name, paths))
                        .map(|(name, value)| (name, value)),
                );
            }
        }
        command.env("GIT_TERMINAL_PROMPT", "0");
    }
}

fn passes(name: &OsStr, paths: PathMode) -> bool {
    let name = name.as_encoded_bytes();
    !REPOSITORY_VARS.iter().any(|var| name == var.as_bytes())
        && !name.starts_with(b"GIT_CONFIG_KEY_")
        && !name.starts_with(b"GIT_CONFIG_VALUE_")
        && (paths == PathMode::Inherited || !PATHSPEC_VARS.iter().any(|var| name == var.as_bytes()))
}
