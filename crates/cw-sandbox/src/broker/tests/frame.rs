use std::io::Cursor;

use crate::broker::frame::{FrameError, read_frame, write_frame};

const CAP: u32 = 64;

#[test]
fn an_oversized_frame_is_refused_before_its_body_is_read() {
    let declared = CAP + 1;
    let mut wire = declared.to_be_bytes().to_vec();
    wire.extend_from_slice(b"body bytes the reader must not consume");
    let mut reader = Cursor::new(wire);

    let error = read_frame(&mut reader, CAP).expect_err("frame over the cap");

    assert!(
        matches!(error, FrameError::TooLarge { declared: seen } if seen == declared),
        "unexpected frame error: {error:?}"
    );
    assert_eq!(
        reader.position(),
        4,
        "only the length may be consumed from an oversized frame"
    );
}

#[test]
fn a_frame_at_the_cap_round_trips_and_a_short_one_is_an_error() {
    let body = vec![7u8; CAP as usize];
    let mut wire = Vec::new();
    write_frame(&mut wire, &body).expect("encode");
    assert_eq!(&wire[..4], &CAP.to_be_bytes());

    let read = read_frame(&mut Cursor::new(wire.clone()), CAP).expect("frame at the cap");
    assert_eq!(read, body);

    wire.pop();
    let error = read_frame(&mut Cursor::new(wire), CAP).expect_err("short body");
    assert!(matches!(error, FrameError::Io(_)), "{error:?}");
}
