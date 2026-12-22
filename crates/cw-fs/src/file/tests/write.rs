//! The temporary file a write goes through.

use crate::file::write::stage;

#[test]
fn a_file_still_being_written_carries_this_crates_prefix() -> Result<(), Box<dyn std::error::Error>>
{
    let dir = tempfile::tempdir()?;

    let staged = stage(&dir.path().join("record"), b"bytes")?;

    let name = staged.path().file_name().and_then(|name| name.to_str());
    assert!(
        name.is_some_and(|name| name.starts_with(".cw-fs-tmp-")),
        "{name:?}"
    );
    Ok(())
}
