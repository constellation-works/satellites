//! The one write of an append.

use std::io;

use crate::file::append::write_once;

/// Fails with each listed error in turn, then accepts what it is given.
struct Failing(Vec<io::ErrorKind>);

impl io::Write for Failing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        match self.0.pop() {
            Some(kind) => Err(kind.into()),
            None => Ok(bytes.len()),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn only_an_interrupted_write_is_made_again() {
    let interrupted = io::ErrorKind::Interrupted;
    let mut writer = Failing(vec![interrupted, interrupted]);
    assert!(write_once(&mut writer, b"line").is_ok_and(|count| count == 4));

    let mut writer = Failing(vec![io::ErrorKind::StorageFull]);
    let failed = write_once(&mut writer, b"line");
    assert!(failed.is_err_and(|error| error.kind() == io::ErrorKind::StorageFull));
}
