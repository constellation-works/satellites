use crate::bwrap::wrapper::{Entry, ownership_refusal};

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
