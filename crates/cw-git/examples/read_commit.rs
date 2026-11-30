//! Read a commit id and list its entries from a caller-supplied repository.

use cw_git::{Git, Rev};
use std::io;
use std::path::PathBuf;

#[expect(
    clippy::disallowed_methods,
    clippy::print_stdout,
    reason = "the example's composition root captures the search path and prints the result"
)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "usage: read_commit <repository>",
            )
        })?;
    let git = Git::sealed(root.canonicalize()?, std::env::var_os("PATH"));
    let commit = git.commit(&Rev::new("HEAD")?)?;
    println!("{commit}");
    for entry in git.entries(&commit, "")? {
        println!("{:?} {}", entry.kind, String::from_utf8_lossy(&entry.path));
    }
    Ok(())
}
