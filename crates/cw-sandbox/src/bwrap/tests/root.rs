use std::path::{Path, PathBuf};

use crate::bwrap::root::{append_entries, validate_root};
use crate::error::{Error, Result};

/// Render a made-up root: each entry, and for a link its target and owner.
fn render(entries: &[(&str, Option<(&str, u32)>)]) -> Result<Vec<String>> {
    let link = |path: &Path| {
        entries
            .iter()
            .find(|(name, _)| path == Path::new(name))
            .and_then(|(_, link)| *link)
    };
    let mut args = Vec::new();
    append_entries(
        &mut args,
        entries
            .iter()
            .map(|(name, _)| PathBuf::from(name))
            .collect(),
        |path| Ok((link(path).is_some(), link(path).map_or(0, |(_, uid)| uid))),
        |path| Ok(PathBuf::from(link(path).map_or("", |(target, _)| target))),
    )?;
    Ok(args)
}

#[test]
fn each_host_entry_is_bound_read_only_and_a_link_stays_a_link() {
    let args = render(&[
        ("/bin", Some(("usr/bin", 0))),
        ("/dev", None),
        ("/etc", None),
        ("/proc", None),
        ("/tmp", None),
        ("/usr", None),
    ])
    .expect("a root-owned root renders");

    assert_eq!(
        args,
        [
            "--symlink",
            "usr/bin",
            "/bin",
            "--ro-bind",
            "/etc",
            "/etc",
            "--ro-bind",
            "/usr",
            "/usr"
        ]
    );
}

#[test]
fn a_link_in_the_root_that_root_does_not_own_refuses_the_plan() {
    let error = render(&[("/etc", None), ("/opt", Some(("/home/user/opt", 1000)))])
        .expect_err("a user-owned link is refused");

    assert!(matches!(error, Error::HostRoot { .. }), "{error}");
}

#[test]
fn a_root_someone_else_could_change_refuses_the_plan() {
    assert!(validate_root(0, 0o755).is_ok());
    assert!(validate_root(0, 0o555).is_ok());
    for (uid, mode) in [(1000, 0o755), (0, 0o775), (0, 0o757), (0, 0o1777)] {
        let error = validate_root(uid, mode).expect_err("a changeable root is refused");
        assert!(matches!(error, Error::HostRoot { .. }), "{uid} {mode:o}");
    }
}

#[cfg(unix)]
#[test]
fn an_entry_whose_name_is_not_utf8_refuses_the_plan() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt as _;

    let mut args = Vec::new();
    let error = append_entries(
        &mut args,
        vec![PathBuf::from(OsString::from_vec(b"/caf\xe9".to_vec()))],
        |_| Ok((false, 0)),
        |_| Ok(PathBuf::new()),
    )
    .expect_err("a name that is not text is refused");

    assert!(matches!(error, Error::NotText { .. }), "{error}");
}
