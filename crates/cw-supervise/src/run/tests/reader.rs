//! What a reader keeps once its capture was taken.

use std::io::{self, Write as _};
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Instant;

use crate::Cap;
use crate::run::reader::Reader;

#[test]
fn a_collected_reader_stores_nothing_and_goes_on_draining() -> io::Result<()> {
    check(|reader| {
        let (_cap, taken) = reader.collect(Instant::now());
        assert!(!taken.complete);
    })
}

#[test]
fn a_dropped_reader_stores_nothing_and_goes_on_draining() -> io::Result<()> {
    check(drop)
}

/// Give up a reader whose pipe is still held, as `give_up` does, then check
/// what its thread does with more bytes.
fn check(give_up: impl FnOnce(Reader)) -> io::Result<()> {
    let (pipe, mut writer) = io::pipe()?;
    let (overflow, _overflowed) = mpsc::channel();
    let reader = Reader::start(pipe, Cap::truncate(16), overflow)?;
    let captured = Arc::clone(&reader.captured);

    give_up(reader);

    // More than a pipe holds: it is written only if something reads it.
    writer.write_all(&vec![b'x'; 1 << 20])?;
    assert!(captured.lock().is_ok_and(|held| held.is_none()));
    Ok(())
}
