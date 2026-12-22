#![expect(
    clippy::disallowed_methods,
    reason = "wrapper fixture: makes a candidate, its links and its mode, and reads its owner"
)]

use std::fs;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};

use crate::Error;
use crate::bwrap::Wrapper;
use crate::bwrap::wrapper::{Entry, ownership_refusal};
#[cfg(target_os = "linux")]
use crate::bwrap::{Network, Plan};

#[test]
fn a_wrapper_file_must_be_a_root_owned_executable_nobody_else_can_write() {
    let file = |uid, mode| ownership_refusal(Entry::File, true, uid, mode);

    assert_eq!(file(0, 0o755), None);
    assert_eq!(file(0, 0o555), None);
    assert_eq!(file(1000, 0o755), Some("is not owned by root"));
    assert_eq!(file(0, 0o775), Some("is writable by group or others"));
    assert_eq!(file(0, 0o757), Some("is writable by group or others"));
    assert_eq!(file(0, 0o4755), Some("is setuid or setgid"));
    assert_eq!(file(0, 0o2755), Some("is setuid or setgid"));
    assert_eq!(file(0, 0o644), Some("is not executable"));
    assert_eq!(
        ownership_refusal(Entry::File, false, 0, 0o755),
        Some("is not a regular file")
    );
}

#[test]
fn a_directory_above_a_wrapper_must_be_root_owned_and_closed_to_others() {
    let directory = |uid, mode| ownership_refusal(Entry::Directory, true, uid, mode);

    assert_eq!(directory(0, 0o755), None);
    // Setgid and no execute bit disqualify a file, not a directory.
    assert_eq!(directory(0, 0o2755), None);
    assert_eq!(directory(0, 0o700), None);
    assert_eq!(directory(1000, 0o755), Some("is not owned by root"));
    assert_eq!(directory(0, 0o1777), Some("is writable by group or others"));
    assert_eq!(
        ownership_refusal(Entry::Directory, false, 0, 0o755),
        Some("is not a real directory")
    );
}

/// A candidate wrapper in a directory this user owns is not one a plan
/// runs.
#[test]
fn a_candidate_wrapper_this_user_could_replace_is_refused() {
    let dir = tempfile::tempdir().expect("a temporary root");
    let root = dir.path().canonicalize().expect("canonical root");
    let candidate = root.join("bwrap");
    fs::write(&candidate, b"#!/bin/sh\n").expect("a candidate");
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o755)).expect("executable");

    let link = root.join("linked-wrapper");
    let ancestor = root.join("linked-dir");
    symlink(&candidate, &link).expect("link to candidate");
    symlink(&root, &ancestor).expect("link to parent");
    for path in [
        PathBuf::from("bwrap"),
        link,
        ancestor.join("bwrap"),
        root.join("../bwrap"),
    ] {
        let untrusted = Wrapper::Candidate(path);
        let check = untrusted.verified();
        assert!(matches!(check, Err(Error::Untrusted { .. })), "{check:?}");
        #[cfg(target_os = "linux")]
        {
            let plan = Plan::empty_root(untrusted, Network::None);
            let command = plan.confine("/bin/true", std::iter::empty::<&str>());
            assert!(
                matches!(command, Err(Error::Untrusted { .. })),
                "{command:?}"
            );
        }
    }
    let wrapper = Wrapper::Candidate(candidate.clone());
    let verified = wrapper.verified();

    assert_eq!(wrapper.path(), candidate);
    assert_eq!(Wrapper::Host.path(), Path::new("/usr/bin/bwrap"));
    if fs::metadata(&candidate).expect("inspect it").uid() == 0 {
        // Run as root, the file is root's and the check has nothing to
        // refuse.
        return;
    }
    assert!(
        matches!(&verified, Err(Error::Untrusted { path, .. }) if *path == candidate),
        "{verified:?}"
    );
}
