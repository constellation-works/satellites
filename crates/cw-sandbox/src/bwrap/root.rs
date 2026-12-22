//! The read-only host view beneath Bubblewrap's own root.
//!
//! In a single-user namespace a bind of the host root reports an unmapped
//! owner even for `/`. A program that checks every ancestor of a private
//! directory then rejects its own files under the private `/tmp`. So the
//! namespace mapping is kept and Bubblewrap creates the root itself: each
//! top-level entry of the host is bound read-only beneath it, and a
//! non-recursive remount seals it without changing any child mount.

use std::path::{Path, PathBuf};

use super::plan::Network;
use super::text;
use crate::error::{Error, Result};

/// The start of the host-read-only posture: the namespaces, each host
/// entry, then private `/dev`, `/proc` and `/tmp` and a sealed root.
///
/// Off Linux the host's root is not listed as though it were a Linux
/// host's: one bind of `/` stands for the entries, and the plan is for
/// reading, since nothing there can launch it.
///
/// The index returned beside the arguments is where the seal begins:
/// every bind before it is the host view itself, not a caller's grant,
/// so a later clause that refuses what the plan grants must not count
/// them.
pub(super) fn host_readonly() -> Result<(Vec<String>, usize)> {
    let mut args = namespace();
    if cfg!(target_os = "linux") {
        host_entries(&mut args)?;
    } else {
        args.extend(["--ro-bind", "/", "/"].map(String::from));
    }
    let host_end = args.len();
    seal(&mut args);
    Ok((args, host_end))
}

/// [`host_readonly`] with the host entries left out, so the arguments are
/// the same on every machine.
pub(super) fn render_only() -> Vec<String> {
    let mut args = namespace();
    seal(&mut args);
    args
}

/// The start of a constructed root: the namespaces, `/proc` and `/dev`,
/// and nothing of the host.
pub(super) fn empty_root(network: Network) -> Vec<String> {
    let mut args =
        Vec::from(["--unshare-all", "--new-session", "--die-with-parent"].map(String::from));
    if network == Network::Host {
        args.push("--share-net".to_owned());
    }
    args.extend(["--proc", "/proc", "--dev", "/dev"].map(String::from));
    args
}

fn namespace() -> Vec<String> {
    Vec::from(
        [
            "--die-with-parent",
            "--new-session",
            "--unshare-all",
            "--share-net",
        ]
        .map(String::from),
    )
}

fn seal(args: &mut Vec<String>) {
    args.extend(
        [
            "--dev",
            "/dev",
            "--proc",
            "/proc",
            "--tmpfs",
            "/tmp",
            "--remount-ro",
            "/",
        ]
        .map(String::from),
    );
}

/// One read-only bind per top-level entry of `/`. A root that someone
/// other than the administrator could change is refused: no trusted-looking
/// root is put in its place.
fn host_entries(args: &mut Vec<String>) -> Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let root = Path::new("/");
    let failed = |error| Error::io("list the host root", root, error);
    let metadata = root.symlink_metadata().map_err(failed)?;
    validate_root(metadata.uid(), metadata.mode())?;
    let mut entries = root
        .read_dir()
        .map_err(failed)?
        .map(|entry| entry.map(|item| item.path()))
        .collect::<std::io::Result<Vec<_>>>()
        .map_err(failed)?;
    entries.sort();
    append_entries(
        args,
        entries,
        |path| {
            let metadata = path
                .symlink_metadata()
                .map_err(|error| Error::io("inspect host root entry", path, error))?;
            Ok((metadata.is_symlink(), metadata.uid()))
        },
        |path| {
            path.read_link()
                .map_err(|error| Error::io("read host root link", path, error))
        },
    )
}

pub(super) fn validate_root(uid: u32, mode: u32) -> Result<()> {
    if uid != 0 || mode & 0o022 != 0 {
        return Err(Error::HostRoot {
            reason: "it must be owned by root and not writable by group or others",
        });
    }
    Ok(())
}

/// Append the bind for each of `entries`. `inspect` answers whether an
/// entry is a symbolic link and who owns it; `read_link` gives a link's
/// target.
pub(super) fn append_entries(
    args: &mut Vec<String>,
    entries: Vec<PathBuf>,
    inspect: impl Fn(&Path) -> Result<(bool, u32)>,
    read_link: impl Fn(&Path) -> Result<PathBuf>,
) -> Result<()> {
    for path in entries {
        let name = text("host root entry", &path)?;
        if matches!(name, "/dev" | "/proc" | "/tmp") {
            continue;
        }
        // A merged-`/usr` link stays a link. A second bind of its target
        // would be another path around a later mask.
        let (is_link, uid) = inspect(&path)?;
        if is_link {
            if uid != 0 {
                return Err(Error::HostRoot {
                    reason: "a symbolic link in it is not owned by root",
                });
            }
            let target = read_link(&path)?;
            args.extend(
                ["--symlink", text("host root link target", &target)?, name].map(String::from),
            );
        } else {
            args.extend(["--ro-bind", name, name].map(String::from));
        }
    }
    Ok(())
}
