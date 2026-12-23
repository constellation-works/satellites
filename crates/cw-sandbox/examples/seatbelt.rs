//! Write a Seatbelt profile for one workspace and, on macOS, run a shell
//! under it.
//!
//! Usage: `seatbelt <workspace-directory>`. The child may write the
//! workspace, may not read `<workspace>/config/secret` or move the
//! directory that holds it, and has no network. The example prints the
//! profile, and on a host where Seatbelt cannot confine a child it stops
//! there.

#[cfg(unix)]
use cw_sandbox::seatbelt::{Network, Profile, probe, subpath};
#[cfg(unix)]
use std::path::Path;

/// Where `/bin/sh` and `cat` run from on macOS. The crate ships no such
/// list: which system paths a child may read is the caller's decision.
#[cfg(unix)]
const RUNTIME: &str = "(subpath \"/usr\") (subpath \"/bin\") (subpath \"/System\") \
                       (subpath \"/Library/Apple\") (subpath \"/private/var/db/dyld\") \
                       (literal \"/dev/null\")";

/// What the confined shell tries.
#[cfg(unix)]
const SCRIPT: &str = "echo made > made; echo \"write in the workspace: $?\"; \
                      cat config/secret/key 2>/dev/null; echo \"read of the secret: $?\"; \
                      mv config/secret config/aside 2>/dev/null; echo \"move of the secret: $?\"; \
                      mv config aside 2>/dev/null; echo \"move of what holds it: $?\"";

#[cfg(unix)]
#[expect(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "the example's composition root reads its argument, prints the profile and runs \
              the child"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(workspace) = std::env::args_os().nth(1) else {
        return Err("usage: seatbelt <workspace-directory>".into());
    };
    let workspace = Path::new(&workspace).canonicalize()?;
    let Some(root) = workspace.to_str() else {
        return Err("the workspace path is not UTF-8".into());
    };
    // The caller's rules: write the workspace, never read its secret.
    let modify = [format!("{root}/**")];
    let read = [format!("!{root}/config/secret/**")];

    // 1. Start from deny default and add the caller's own grants: the
    //    programs to run, and reads of the workspace.
    let mut profile = Profile::deny_default();
    profile.raw(&format!(
        "(allow process-exec {RUNTIME})\n(allow file-read* {RUNTIME} {})\n\
         (allow file-write-data (literal \"/dev/null\"))\n",
        subpath(&workspace)?
    ));
    // 2. The write rules, then a pin on each writable directory above a
    //    denied path, so the secret cannot be reached by moving `config`.
    profile.write_rules(&modify, None)?;
    let unlisted = profile.pin_denied_ancestors(&read, &modify, &[])?;
    // 3. The read denies last: they outrank the general allows before them,
    //    and each also refuses renaming what it denies.
    profile.read_denies(&read)?;
    profile.network(Network::None);
    print!("{}", profile.text());
    for directory in unlisted {
        println!("not searched for denied names: {}", directory.display());
    }

    // 4. Ask whether a child can be confined here before building on it.
    let found = probe();
    if !found.available() {
        println!("not run: {found:?}");
        return Ok(());
    }
    // 5. The command is the wrapper, with an empty environment.
    let status = profile
        .confine("/bin/sh", ["-c", SCRIPT])?
        .current_dir(&workspace)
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
    println!("seatbelt needs a Unix: the profile writer is not built here");
}
