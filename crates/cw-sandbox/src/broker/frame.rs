//! The frame: a four-byte big-endian body length, then that many bytes.
//!
//! The length is compared with the reader's cap before any body byte is
//! read or allocated, so an oversized frame is refused without being
//! buffered. One connection carries one frame each way.

use std::io::{self, Read, Write};

/// Why a frame could not be read.
#[derive(Debug)]
pub(crate) enum FrameError {
    /// The declared body length is over the cap. No body byte was read.
    TooLarge {
        /// The length the frame declared.
        declared: u32,
    },
    /// The peer closed, timed out, or sent a short frame.
    Io(io::Error),
}

/// Read one frame whose body is at most `cap` bytes.
pub(crate) fn read_frame(reader: &mut impl Read, cap: u32) -> Result<Vec<u8>, FrameError> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header).map_err(FrameError::Io)?;
    let declared = u32::from_be_bytes(header);
    if declared > cap {
        return Err(FrameError::TooLarge { declared });
    }
    let mut body = vec![0u8; declared as usize];
    reader.read_exact(&mut body).map_err(FrameError::Io)?;
    Ok(body)
}

/// Write one frame. A body longer than a four-byte length can declare is
/// refused before anything is written.
pub(crate) fn write_frame(writer: &mut impl Write, body: &[u8]) -> io::Result<()> {
    let declared = u32::try_from(body.len())
        .map_err(|_error| io::Error::new(io::ErrorKind::InvalidInput, "frame body too large"))?;
    writer.write_all(&declared.to_be_bytes())?;
    writer.write_all(body)?;
    writer.flush()
}
