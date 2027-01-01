//! The drain of an overlong line.

use std::io::{self, BufReader, Read};

use crate::confirmation::discard_line;

/// Fails its first read as interrupted, then yields `rest`.
struct InterruptedOnce<'a> {
    interrupted: bool,
    rest: &'a [u8],
}

impl Read for InterruptedOnce<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if !self.interrupted {
            self.interrupted = true;
            return Err(io::ErrorKind::Interrupted.into());
        }
        self.rest.read(buffer)
    }
}

#[test]
fn an_interrupted_read_is_repeated_and_the_next_line_is_kept() -> io::Result<()> {
    let mut input = BufReader::new(InterruptedOnce {
        interrupted: false,
        rest: b"the rest of a long line\nnext\n",
    });
    discard_line(&mut input)?;
    let mut left = String::new();
    input.read_to_string(&mut left)?;
    assert_eq!(left, "next\n");
    Ok(())
}
