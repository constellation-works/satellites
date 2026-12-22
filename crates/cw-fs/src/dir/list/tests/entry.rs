use std::ffi::OsString;
use std::io;
use std::path::Path;

use crate::dir::list::names_in;
use crate::error::Error;

fn a_name_then(kind: io::ErrorKind) -> impl Iterator<Item = io::Result<OsString>> {
    [Ok(OsString::from("seen")), Err(kind.into())].into_iter()
}

#[test]
fn not_found_after_a_name_lists_as_empty() {
    let names = names_in(Path::new("gone"), a_name_then(io::ErrorKind::NotFound))
        .expect("an empty listing");

    assert!(names.is_empty(), "{names:?}");
}

#[test]
fn another_error_after_a_name_is_returned() {
    let result = names_in(
        Path::new("dir"),
        a_name_then(io::ErrorKind::PermissionDenied),
    );

    assert!(
        matches!(
            &result,
            Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::PermissionDenied
        ),
        "{result:?}"
    );
}
