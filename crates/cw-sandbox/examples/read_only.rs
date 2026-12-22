//! Run `cat <file>` in a child that may read one directory and the system
//! runtime, and nothing else.
//!
//! Usage: `read_only <readable-directory> <file>`. On Linux with
//! Landlock, a file under the directory is printed and any other file is
//! refused by the kernel.

#[cfg(target_os = "linux")]
use cw_sandbox::landlock::{self, Boundary, Extra, PathGrant, Ruleset, Scope};
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::process::Command;
#[cfg(target_os = "linux")]
use std::time::Duration;

/// What `cat` needs to start on an ordinary Linux host. The crate ships no
/// such list: which system paths a child may read is the caller's decision.
#[cfg(target_os = "linux")]
const RUNTIME: [&str; 5] = ["/usr", "/bin", "/lib", "/lib64", "/etc/ld.so.cache"];

#[cfg(target_os = "linux")]
#[expect(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "the example's composition root reads its arguments and prints the result"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(root), Some(file)) = (arguments.next(), arguments.next()) else {
        return Err("usage: read_only <readable-directory> <file>".into());
    };

    // 1. Check the rights against the kernel before anything is compiled.
    //    This one leaves writes and TCP as they are without a sandbox.
    let scope = Scope {
        confine_writes: false,
        deny_tcp: false,
    }
    .require(landlock::abi())?;

    // 2. Compile the grants. The runtime grants are carved by the
    //    boundary's read restrictions, like its own roots.
    let runtime: Vec<PathGrant> = RUNTIME
        .iter()
        .filter_map(|path| Path::new(path).canonicalize().ok())
        .map(|path| {
            if path.is_dir() {
                PathGrant::read_tree(path)
            } else {
                PathGrant::read_file(path)
            }
        })
        .collect();
    let compiled = Boundary {
        read: vec![PathBuf::from(root).canonicalize()?],
        ..Boundary::default()
    }
    .grants(Extra {
        carved: &runtime,
        uncarved: &[],
    })?;
    for notice in &compiled.notices {
        println!("note: {notice}");
    }

    // 3. Build the ruleset and attach it. The command holds it from here.
    let mut command = Command::new("cat");
    command.arg(file).env_clear().env("PATH", "/usr/bin:/bin");
    Ruleset::new(&compiled.grants, scope)?.confine(&mut command)?;

    // The crate does not run the child: `cw-supervise` does, with a deadline.
    let outcome = cw_supervise::Run::new(command, Duration::from_secs(10)).run()?;
    println!("{:?}", outcome.end);
    print!("{}", String::from_utf8_lossy(&outcome.stdout.bytes));
    print!("{}", String::from_utf8_lossy(&outcome.stderr.bytes));
    Ok(())
}

#[cfg(not(target_os = "linux"))]
#[expect(
    clippy::print_stdout,
    reason = "the example says why it does nothing on this system"
)]
fn main() {
    println!("read_only needs Linux: a Landlock ruleset exists on Linux only");
}
