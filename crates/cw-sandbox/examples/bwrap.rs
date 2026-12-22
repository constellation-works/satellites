//! Write a Bubblewrap plan for one workspace and, on Linux, run a shell
//! under it.
//!
//! Usage: `bwrap <workspace-directory>`. The child sees the host read-only,
//! may write the workspace, and may not write `<workspace>/config`, which
//! the example creates, or move it aside. The example prints the options,
//! and on a host where Bubblewrap cannot confine a child it stops there.

#[cfg(unix)]
use cw_sandbox::bwrap::{Plan, Rules, Unmountable, probe};
#[cfg(unix)]
use std::path::Path;

/// What the confined shell tries.
#[cfg(unix)]
const SCRIPT: &str = "echo made > made; echo \"write in the workspace: $?\"; \
                      (echo changed > config/key) 2>/dev/null; echo \"write of the key: $?\"; \
                      mv config aside 2>/dev/null; echo \"move of what holds it: $?\"; \
                      (echo out > /usr/made) 2>/dev/null; echo \"write to the host: $?\"";

#[cfg(unix)]
#[expect(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "the example's composition root reads its argument, creates the directory it \
              denies, prints the plan and runs the child"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(workspace) = std::env::args_os().nth(1) else {
        return Err("usage: bwrap <workspace-directory>".into());
    };
    let workspace = Path::new(&workspace).canonicalize()?;
    let Some(root) = workspace.to_str() else {
        return Err("the workspace path is not UTF-8".into());
    };
    std::fs::create_dir_all(workspace.join("config"))?;
    std::fs::write(workspace.join("config/key"), "key\n")?;
    // The caller's rules: write the workspace, never its configuration.
    let modify = [format!("{root}/**"), format!("!{root}/config/**")];

    // 1. Ask whether a child can be confined here, and with which wrapper.
    let found = probe(None);
    let Some(wrapper) = found.wrapper() else {
        // Off Linux, or without a usable Bubblewrap, show the options only.
        let rules = Rules::expand(&modify, None)?;
        let mut plan = Plan::render_only();
        for grant in plan.rules(&rules, Unmountable::Refuse)?.grants {
            println!("{grant}");
        }
        println!("{}", plan.args().join(" "));
        println!("not run: {found:?}");
        return Ok(());
    };
    // 2. Walk the filesystem once for what the rules mount.
    let rules = Rules::expand(&modify, None)?;
    // 3. The host read-only, the parents of a deny under /tmp restored,
    //    then the rules: a deny that no mount could hold refuses the plan.
    let mut plan = Plan::host_readonly(wrapper.clone())?;
    plan.restore_scratch(&rules)?;
    for grant in plan.rules(&rules, Unmountable::Refuse)?.grants {
        println!("{grant}");
    }
    plan.chdir(&workspace)?;
    println!("{}", plan.args().join(" "));

    // 4. The command is the wrapper, with an empty environment.
    let status = plan
        .confine("/bin/sh", ["-c", SCRIPT])?
        .env("PATH", "/usr/bin:/bin")
        .status()?;
    println!("the child ended with {status}");
    Ok(())
}

#[cfg(not(unix))]
#[expect(
    clippy::print_stdout,
    reason = "the example says why it does nothing on this system"
)]
fn main() {
    println!("bwrap needs a Unix: the plan writer is not built here");
}
