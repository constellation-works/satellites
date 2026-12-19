//! Call argument, profile and supervision behavior through the public API.

#![cfg(any(target_os = "linux", target_os = "macos"))]
#![expect(
    clippy::disallowed_methods,
    reason = "integration tests create and inspect private Git fixtures and programs"
)]

use cw_git::test_support::{SEARCH_PATH, TestRepo};
use cw_git::{Call, Error, Git, Rev};
use cw_supervise::{End, Run};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

/// Set only for the re-launched signal-death helper process.
const CASE: &str = "CW_GIT_SIGNAL_TEST";

/// How long the outer signal-death test waits for its helper process.
const HELPER_DEADLINE: Duration = Duration::from_secs(20);

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn isolated_vars() -> [(OsString, OsString); 4] {
    [
        ("PATH".into(), SEARCH_PATH.into()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_CONFIG_GLOBAL".into(), "/dev/null".into()),
        ("LC_ALL".into(), "C".into()),
    ]
}

fn script(path: &Path, body: &str) -> std::io::Result<()> {
    fs::write(path, format!("#!/bin/sh\n{body}\n"))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

#[test]
fn long_and_short_option_values_stay_values() -> TestResult {
    let repo = TestRepo::new()?;
    let git = repo.sealed();
    let short_value = "--no-verify";
    git.run(
        &Call::new("commit")
            .flag("--allow-empty")
            .value("-m", short_value),
    )?;

    let head = Rev::new("HEAD")?;
    let actual_message = git.run(
        &Call::new("log")
            .rev(&head)
            .flag("-1")
            .value("--format", "%s"),
    )?;
    assert_eq!(actual_message.stdout, b"--no-verify\n");

    let verify = git.run(
        &Call::new("log")
            .flag("-1")
            .value("--format", "--verify %s")
            .rev(&head),
    )?;
    assert_eq!(verify.stdout, b"--verify --no-verify\n");

    assert!(matches!(
        git.run(&Call::new("--git-dir").flag("/")),
        Err(Error::Failed { .. })
    ));
    Ok(())
}

#[test]
fn user_paths_stay_literal_with_or_without_magic_pathspecs() -> TestResult {
    let repo = TestRepo::new()?;
    for name in ["*.txt", "bait.txt", ":notes", "ignore.txt", "--stage"] {
        fs::write(repo.root().join(name), b"fixture")?;
    }
    repo.commit_all("paths")?;
    let literal = Call::new("ls-files")
        .flag("-z")
        .path("*.txt")
        .path(":notes")
        .path("--stage");
    let mixed = Call::new("ls-files")
        .flag("-z")
        .path("*.txt")
        .path(":notes")
        .path("--stage")
        .path("ignore.txt")
        .pathspec(":(exclude)ignore.txt");
    let explicit_glob = Call::new("ls-files").flag("-z").pathspec(":(glob)*.txt");

    let hostile = isolated_vars().into_iter().chain([
        ("GIT_LITERAL_PATHSPECS".into(), "1".into()),
        ("GIT_GLOB_PATHSPECS".into(), "1".into()),
        ("GIT_NOGLOB_PATHSPECS".into(), "1".into()),
        ("GIT_ICASE_PATHSPECS".into(), "1".into()),
    ]);
    let operator = Git::operator(repo.root(), hostile);
    for git in [repo.sealed(), &operator] {
        assert_eq!(git.run(&literal)?.stdout, b"*.txt\0--stage\0:notes\0");
        assert_eq!(git.run(&mixed)?.stdout, b"*.txt\0--stage\0:notes\0");
        assert_eq!(
            git.run(&explicit_glob)?.stdout,
            b"*.txt\0bait.txt\0ignore.txt\0"
        );
    }
    Ok(())
}

#[test]
fn repository_overrides_never_reach_the_operator_child() -> TestResult {
    let repo = TestRepo::new()?;
    let other = TestRepo::new()?;
    fs::write(repo.root().join("own"), b"one")?;
    repo.commit_all("own")?;
    fs::write(other.root().join("other"), b"two")?;
    other.commit_all("other")?;
    fs::write(repo.root().join("own"), b"modified")?;

    let local_vars = String::from_utf8(repo.git(["rev-parse", "--local-env-vars"])?.stdout)?;
    let supplied = local_vars
        .lines()
        .filter(|name| !matches!(*name, "GIT_DIR" | "GIT_INDEX_FILE" | "GIT_WORK_TREE"))
        .map(|name| (OsString::from(name), OsString::from("sentinel")));
    let vars = isolated_vars().into_iter().chain(supplied).chain([
        ("GIT_DIR".into(), other.root().join(".git").into_os_string()),
        (
            "GIT_INDEX_FILE".into(),
            other.root().join(".git/index").into_os_string(),
        ),
        ("GIT_WORK_TREE".into(), other.root().as_os_str().to_owned()),
        ("GIT_CONFIG_KEY_0".into(), "core.bare".into()),
        ("GIT_CONFIG_VALUE_0".into(), "true".into()),
        ("GIT_CEILING_DIRECTORIES".into(), "/".into()),
        ("GIT_TERMINAL_PROMPT".into(), "1".into()),
        ("GIT_NAMESPACE".into(), "other".into()),
    ]);
    let git = Git::operator(repo.root(), vars);
    assert_eq!(
        git.commit(&Rev::new("HEAD")?)?,
        repo.sealed().commit(&Rev::new("HEAD")?)?
    );
    let call = Call::new("status").flag("--porcelain=v1");
    assert_eq!(git.run(&call)?.stdout, b" M own\n");

    let command = git.command(&call);
    let env: std::collections::BTreeMap<_, _> = command.get_envs().collect();
    for denied in
        local_vars
            .lines()
            .chain(["GIT_CONFIG_KEY_0", "GIT_CONFIG_VALUE_0", "GIT_NAMESPACE"])
    {
        assert!(
            !env.contains_key(OsStr::new(denied)),
            "{denied} reached the child"
        );
    }
    assert_eq!(
        env.get(OsStr::new("GIT_CEILING_DIRECTORIES"))
            .copied()
            .flatten(),
        repo.root().parent().map(Path::as_os_str)
    );
    assert_eq!(
        env.get(OsStr::new("GIT_TERMINAL_PROMPT"))
            .copied()
            .flatten(),
        Some(OsStr::new("0"))
    );
    Ok(())
}

#[test]
fn sealed_calls_disable_hooks_fsmonitor_and_per_protocol_overrides() -> TestResult {
    let repo = TestRepo::new()?;
    fs::write(repo.root().join("tracked"), b"one")?;
    repo.commit_all("first")?;

    let hooks = repo.root().join(".git/fixture-hooks");
    fs::create_dir(&hooks)?;
    script(&hooks.join("pre-commit"), "printf hook > hook-marker")?;
    script(
        &repo.root().join(".git/fsmonitor"),
        "printf monitor > monitor-marker",
    )?;
    repo.git(["config", "--local", "core.hooksPath", ".git/fixture-hooks"])?;
    repo.git(["config", "--local", "core.fsmonitor", ".git/fsmonitor"])?;
    repo.git(["config", "--local", "protocol.allow", "never"])?;
    repo.git(["config", "--local", "protocol.file.allow", "always"])?;

    let other = TestRepo::new()?;
    other.git(["commit", "--allow-empty", "-qm", "remote seed"])?;
    repo.git([
        OsStr::new("remote"),
        OsStr::new("add"),
        OsStr::new("fixture"),
        other.root().as_os_str(),
    ])?;
    let git = repo.sealed();
    let status = Call::new("status").flag("--porcelain=v1");
    let commit = Call::new("commit")
        .flag("--allow-empty")
        .value("-m", "fixture");
    let fetch = Call::new("fetch").flag("fixture");

    git.run(&status)?;
    git.run(&commit)?;
    assert!(!repo.root().join("monitor-marker").exists());
    assert!(!repo.root().join("hook-marker").exists());
    assert!(matches!(
        git.run(&fetch),
        Err(Error::Failed {
            call: "fetch",
            code: Some(_),
            ..
        })
    ));
    assert!(matches!(
        git.commit(&Rev::new("refs/remotes/fixture/main")?),
        Err(Error::RevUnknown { .. })
    ));

    // The programs and local transport work when the operator opts in.
    let operator = Git::operator(repo.root(), isolated_vars());
    operator.run(&status)?;
    operator.run(&commit)?;
    assert_eq!(fs::read(repo.root().join("monitor-marker"))?, b"monitor");
    assert_eq!(fs::read(repo.root().join("hook-marker"))?, b"hook");
    operator.run(&fetch)?;
    assert_eq!(
        git.commit(&Rev::new("refs/remotes/fixture/main")?)?,
        other.sealed().commit(&Rev::new("HEAD")?)?
    );
    Ok(())
}

#[test]
fn operator_commit_uses_supplied_config_and_hook_environment() -> TestResult {
    let repo = TestRepo::new()?;
    let config = repo.root().join(".git/operator-config");
    fs::write(
        &config,
        b"[user]\nname = Operator Name\nemail = operator@example.invalid\n",
    )?;
    repo.git(["config", "--local", "--remove-section", "user"])?;
    let hook = repo.root().join(".git/hooks/pre-commit");
    fs::create_dir(repo.root().join(".git/hooks"))?;
    script(&hook, r#"printf '%s' "$CW_GIT_TEST_HOOK" > hook-marker"#)?;

    let vars = isolated_vars().into_iter().chain([
        ("GIT_CONFIG_GLOBAL".into(), config.into_os_string()),
        ("CW_GIT_TEST_HOOK".into(), "passed-through".into()),
    ]);
    let git = Git::operator(repo.root(), vars);
    git.run(
        &Call::new("commit")
            .flag("--allow-empty")
            .value("-m", "operator commit"),
    )?;
    assert_eq!(
        fs::read(repo.root().join("hook-marker"))?,
        b"passed-through"
    );
    let author = git.run(&Call::new("log").flag("-1").value("--format", "%an <%ae>"))?;
    assert_eq!(author.stdout, b"Operator Name <operator@example.invalid>\n");
    Ok(())
}

#[test]
fn accepted_exit_codes_and_stdout_limits() -> TestResult {
    let repo = TestRepo::new()?;
    let git = repo.sealed();
    fs::write(repo.root().join("file"), b"staged changes")?;
    repo.git(["add", "file"])?;
    let diff = Call::new("diff").flag("--cached").flag("--quiet");
    assert!(matches!(
        git.run(&diff),
        Err(Error::Failed {
            call: "diff",
            code: Some(1),
            ..
        })
    ));
    let reply = git.run(&diff.exits(&[0, 1]))?;
    assert_eq!(reply.code, 1);
    assert!(reply.stdout.is_empty());

    let version = git.run(&Call::new("version"))?.stdout;
    assert_eq!(
        git.run(&Call::new("version").stdout_cap(version.len()))?
            .stdout,
        version
    );
    assert!(matches!(
        git.run(&Call::new("version").stdout_cap(version.len() - 1)),
        Err(Error::OutputLimit { call: "version" })
    ));
    Ok(())
}

#[test]
fn timeout_applies_per_call_and_the_child_is_reaped() -> TestResult {
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let pid = repo.root().join("git-pid");
    script(
        &bin.join("git"),
        r#"printf '%s' "$$" > "$CW_GIT_TEST_PID"; trap '' TERM; exec /bin/sleep 30"#,
    )?;
    let git = Git::operator(
        repo.root(),
        [
            ("PATH".into(), bin.into_os_string()),
            ("CW_GIT_TEST_PID".into(), pid.clone().into_os_string()),
        ],
    )
    .deadline(Duration::from_secs(10))
    .grace(Duration::from_millis(10));
    let deadline = Duration::from_secs(1);
    let error = git.run(&Call::new("status").deadline(deadline));
    assert!(matches!(
        error,
        Err(Error::TimedOut { call: "status", deadline: actual }) if actual == deadline
    ));

    let pid = fs::read_to_string(pid)?;
    let mut ps = Command::new("/bin/ps");
    ps.args(["-p", &pid, "-o", "pid="]).env_clear();
    let outcome = Run::new(ps, Duration::from_secs(2)).run()?;
    assert!(matches!(outcome.end, End::Exited(status) if status.code() == Some(1)));
    assert!(outcome.stdout.bytes.is_empty());
    Ok(())
}

#[test]
fn stderr_is_bounded() -> TestResult {
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let git = Git::sealed(repo.root(), Some(bin.clone().into_os_string()));
    script(&bin.join("git"), "printf '%070000d' 0 >&2; exit 23")?;
    let result = git.run(&Call::new("status"));
    let Err(Error::Failed {
        call: "status",
        code: Some(23),
        stderr,
    }) = result
    else {
        return Err(format!("expected a Git exit failure, got {result:?}").into());
    };
    assert_eq!(stderr.len(), 64 << 10);
    assert!(stderr.ends_with("[stderr truncated]"));
    Ok(())
}

/// Re-launch this binary on the ignored signal-death helper, in its own
/// process group, so the death can neither be caused by a signal a
/// concurrent test's live `Run` sweeps into this process group nor reach
/// those tests. The outer test holds no `Run` while the helper runs.
#[test]
fn a_signal_death_has_no_exit_code() -> TestResult {
    let mut command = Command::new(env::current_exe()?);
    command
        .args(["--exact", "signal_death_helper", "--ignored", "--nocapture"])
        .env_clear()
        .env(CASE, "signal")
        .stdin(Stdio::null())
        .process_group(0);
    if let Some(tmpdir) = env::var_os("TMPDIR") {
        command.env("TMPDIR", tmpdir);
    }
    let mut child = command.spawn()?;
    let until = Instant::now() + HELPER_DEADLINE;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < until => {
                thread::sleep(Duration::from_millis(10));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "signal-death helper did not finish within {HELPER_DEADLINE:?}"
                )
                .into());
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error.into());
            }
        }
    };
    assert!(
        status.success(),
        "isolated signal-death helper failed: {status}"
    );
    Ok(())
}

/// Entry point launched by [`a_signal_death_has_no_exit_code`] with its own
/// process group and no other test's live `Run` beside it.
#[test]
#[ignore = "entry point for the isolated signal-death helper"]
fn signal_death_helper() -> TestResult {
    if env::var_os(CASE).is_none() {
        return Ok(());
    }
    let repo = TestRepo::new()?;
    let bin = repo.root().join("bin");
    fs::create_dir(&bin)?;
    let git = Git::sealed(repo.root(), Some(bin.clone().into_os_string()));
    script(&bin.join("git"), "kill -TERM $$")?;
    let result = git.run(&Call::new("status").exits(&[0, 143]));
    let Err(Error::Failed {
        call: "status",
        code: None,
        ..
    }) = result
    else {
        return Err(format!("expected a Git signal failure, got {result:?}").into());
    };
    Ok(())
}

#[test]
fn command_uses_the_same_arguments_and_environment_as_run() -> TestResult {
    let repo = TestRepo::new()?;
    let input = b"bytes\nwith\0binary".to_vec();
    let call = Call::new("hash-object")
        .flag("--stdin")
        .stdin(input.clone());
    let operator = Git::operator(repo.root(), isolated_vars());
    for git in [repo.sealed(), &operator] {
        let run = git.run(&call)?;
        let command = git.command(&call);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(&args[args.len() - 2..], ["hash-object", "--stdin"]);
        let direct = Run::new(command, Duration::from_secs(10))
            .stdin(input.clone())
            .run()?;
        assert!(matches!(direct.end, End::Exited(status) if status.code() == Some(run.code)));
        assert_eq!(direct.stdout.bytes, run.stdout);
    }
    Ok(())
}

#[test]
fn command_orders_global_options_and_path_operands() -> TestResult {
    let repo = TestRepo::new()?;
    let git = Git::operator(repo.root(), isolated_vars());
    let root = repo.root().as_os_str().to_os_string();
    let head = Rev::new("HEAD")?;

    let no_paths: Vec<_> = git
        .command(&Call::new("rev-parse").flag("--verify").rev(&head))
        .get_args()
        .map(OsStr::to_os_string)
        .collect();
    assert_eq!(
        no_paths,
        vec![
            "--no-pager".into(),
            "-C".into(),
            root.clone(),
            "rev-parse".into(),
            "--verify".into(),
            "HEAD".into(),
        ]
    );

    let literal_paths: Vec<_> = git
        .command(&Call::new("ls-files").path("first").path("second"))
        .get_args()
        .map(OsStr::to_os_string)
        .collect();
    assert_eq!(
        literal_paths,
        vec![
            "--no-pager".into(),
            "-C".into(),
            root.clone(),
            "--literal-pathspecs".into(),
            "ls-files".into(),
            "--".into(),
            "first".into(),
            "second".into(),
        ]
    );

    let mixed_paths: Vec<_> = git
        .command(
            &Call::new("ls-files")
                .path("first")
                .pathspec(":(glob)second")
                .path("third"),
        )
        .get_args()
        .map(OsStr::to_os_string)
        .collect();
    assert_eq!(
        mixed_paths,
        vec![
            "--no-pager".into(),
            "-C".into(),
            root,
            "ls-files".into(),
            "--".into(),
            ":(literal)first".into(),
            ":(glob)second".into(),
            ":(literal)third".into(),
        ]
    );
    Ok(())
}
