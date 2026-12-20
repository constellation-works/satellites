//! An output that escapes every character the SDK leaves raw that a client
//! would show as something else.
//!
//! The SDK serializes each frame itself, with `serde_json`, which escapes
//! only U+0000 to U+001F. Three kinds of character come out as they are,
//! and each changes how a frame reads. DEL (U+007F) and the C1 controls
//! (U+0080 to U+009F) are terminal control. The line and paragraph
//! separators (U+2028 and U+2029) show as a line break, so one frame reads
//! as two lines. The bidirectional formatting characters (U+061C, U+200E,
//! U+200F, U+202A to U+202E and U+2066 to U+2069) reorder the text after
//! them, so the frame reads as other text than it holds. [`EscapeControls`]
//! sits between the SDK and the real output and writes each of them as
//! `\uXXXX`, in lowercase hex like `serde_json`: the same set, written the
//! same way, as the JSON output of `cw-cli`.
//!
//! The rewrite is on bytes and needs no JSON parsing. Each of these
//! characters is not JSON syntax, so it can only sit inside a string, where
//! the escape reads back as the same character. Every other byte passes
//! through unchanged. A UTF-8 sequence that ends one write is held until the
//! next write says what follows it, at most three bytes; one still held at
//! shutdown goes out as it came.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::AsyncWrite;

/// `inner`, with each character [`is_escaped`] names written as a `\uXXXX`
/// escape.
pub(crate) struct EscapeControls<W> {
    inner: W,
    /// Bytes accepted from the SDK, rewritten, and not yet written to `inner`.
    pending: Vec<u8>,
    /// How much of `pending` `inner` has taken.
    sent: usize,
    /// The bytes that end the last write and begin a UTF-8 sequence that the
    /// next write completes: at most three.
    held: Vec<u8>,
}

impl<W> EscapeControls<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            pending: Vec::new(),
            sent: 0,
            held: Vec::new(),
        }
    }

    /// Rewrite `bytes` onto `pending`, after the bytes the last write held.
    fn rewrite(&mut self, bytes: &[u8]) {
        let mut input = std::mem::take(&mut self.held);
        input.extend_from_slice(bytes);
        let mut at = 0;
        while let Some(&lead) = input.get(at) {
            let width = match lead {
                0x00..=0x7f => 1,
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                // A continuation byte, or one that starts no sequence.
                _ => {
                    self.pending.push(lead);
                    at += 1;
                    continue;
                }
            };
            let end = at + width;
            if end > input.len() {
                if input[at + 1..]
                    .iter()
                    .all(|&byte| matches!(byte, 0x80..=0xbf))
                {
                    // The sequence goes on in the next write.
                    self.held = input.split_off(at);
                    return;
                }
                // Not a sequence after all: the lead goes out as it came.
                self.pending.push(lead);
                at += 1;
                continue;
            }
            let Some(character) = decode(&input[at..end]) else {
                self.pending.push(lead);
                at += 1;
                continue;
            };
            if is_escaped(character) {
                self.escape(character);
            } else {
                self.pending.extend_from_slice(&input[at..end]);
            }
            at = end;
        }
    }

    /// `\uXXXX` for `character`, in lowercase hex like `serde_json`.
    fn escape(&mut self, character: char) {
        let code = u32::from(character);
        self.pending
            .extend_from_slice(format!("\\u{code:04x}").as_bytes());
    }
}

impl<W: AsyncWrite + Unpin> EscapeControls<W> {
    /// Write `pending` to `inner` until it is empty.
    fn poll_drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        while self.sent < self.pending.len() {
            let taken =
                ready!(Pin::new(&mut self.inner).poll_write(cx, &self.pending[self.sent..]))?;
            if taken == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.sent += taken;
        }
        self.pending.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }
}

impl<W: AsyncWrite + Unpin> AsyncWrite for EscapeControls<W> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        // The previous write's bytes go first, which also bounds `pending`
        // to one write.
        ready!(this.poll_drain(cx))?;
        this.rewrite(bytes);
        // Accept the rewritten bytes into `pending` before touching `inner`.
        // If draining failed here, the caller would retry the same input while
        // this wrapper still held its rewritten copy. The next write, flush or
        // shutdown drains it and reports any underlying error.
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        // A sequence no later write completed is not UTF-8, so no frame ends
        // with one; it goes out as it came rather than being lost.
        let held = std::mem::take(&mut this.held);
        this.pending.extend_from_slice(&held);
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

/// Whether [`EscapeControls`] writes `character` as an escape: DEL, the C1
/// controls, and the line and paragraph separators and the bidirectional
/// formatting characters.
fn is_escaped(character: char) -> bool {
    matches!(
        character,
        '\u{7f}'..='\u{9f}'
            | '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

/// The character `sequence` encodes, when it is exactly one well-formed
/// UTF-8 sequence.
fn decode(sequence: &[u8]) -> Option<char> {
    std::str::from_utf8(sequence).ok()?.chars().next()
}

#[cfg(test)]
mod tests {
    use futures_util::SinkExt as _;
    use tokio::io::AsyncWriteExt as _;
    use tokio_util::codec::{FramedWrite, LinesCodec};

    use super::*;

    #[derive(Default)]
    struct InterruptedAfterPrefix {
        output: Vec<u8>,
        wrote_prefix: bool,
        interrupted: bool,
    }

    impl AsyncWrite for InterruptedAfterPrefix {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            if bytes.is_empty() {
                return Poll::Ready(Ok(0));
            }
            if !self.wrote_prefix {
                self.output.push(bytes[0]);
                self.wrote_prefix = true;
                return Poll::Ready(Ok(1));
            }
            if !self.interrupted {
                self.interrupted = true;
                return Poll::Ready(Err(io::ErrorKind::Interrupted.into()));
            }
            self.output.extend_from_slice(bytes);
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    struct BrokenPipeWriter;

    impl AsyncWrite for BrokenPipeWriter {
        fn poll_write(
            self: Pin<&mut Self>,
            _cx: &mut Context<'_>,
            _bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()))
        }

        fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }

        fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    /// Write each of `chunks` in turn, then shut down, and return the bytes.
    fn written(chunks: &[&[u8]]) -> Vec<u8> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut output = EscapeControls::new(Vec::new());
            for chunk in chunks {
                output.write_all(chunk).await.unwrap();
                output.flush().await.unwrap();
            }
            output.shutdown().await.unwrap();
            output.inner
        })
    }

    #[test]
    fn del_and_c1_are_escaped_and_everything_else_is_unchanged() {
        let text = "a\u{7f}b\u{80}c\u{85}d\u{9f}e \u{7e}\u{a0}\u{c2}é\u{1b}\"\\\n";
        let expected = "a\\u007fb\\u0080c\\u0085d\\u009fe \u{7e}\u{a0}\u{c2}é\u{1b}\"\\\n";
        assert_eq!(written(&[text.as_bytes()]), expected.as_bytes());
        let plain = "{\"a\":\"é \u{a0} \u{1b}\"}\n";
        assert_eq!(written(&[plain.as_bytes()]), plain.as_bytes());
    }

    #[test]
    fn the_separators_and_bidi_marks_are_escaped_and_their_neighbours_are_not() {
        // Each of the fourteen, and the code point just outside its range.
        let text = "\u{2027}\u{2028}\u{2029}\u{202a}\u{202e}\u{202f}\u{2065}\u{2066}\u{2069}\
                    \u{206a}\u{61b}\u{61c}\u{61d}\u{200c}\u{200d}\u{200e}\u{200f}\u{2010}";
        let expected = "\u{2027}\\u2028\\u2029\\u202a\\u202e\u{202f}\u{2065}\\u2066\\u2069\
                        \u{206a}\u{61b}\\u061c\u{61d}\u{200c}\u{200d}\\u200e\\u200f\u{2010}";
        assert_eq!(written(&[text.as_bytes()]), expected.as_bytes());
    }

    #[test]
    fn a_sequence_split_across_writes_is_escaped_whatever_the_split() {
        let text = "x\u{80}\u{85}é\u{9f}\u{7f}\u{a0}y";
        let expected = "x\\u0080\\u0085é\\u009f\\u007f\u{a0}y";
        let bytes = text.as_bytes();
        for split in 1..bytes.len() {
            let (head, tail) = bytes.split_at(split);
            assert_eq!(
                written(&[head, tail]),
                expected.as_bytes(),
                "split at {split}"
            );
        }
        // One byte at a time.
        let singles: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(written(&singles), expected.as_bytes());
    }

    #[test]
    fn a_three_byte_sequence_split_across_writes_is_escaped_whatever_the_split() {
        let text = "x\u{2028}\u{202e}\u{2066}y\u{200d}z\u{61c}";
        let expected = "x\\u2028\\u202e\\u2066y\u{200d}z\\u061c";
        let bytes = text.as_bytes();
        for split in 1..bytes.len() {
            let (head, tail) = bytes.split_at(split);
            assert_eq!(
                written(&[head, tail]),
                expected.as_bytes(),
                "split at {split}"
            );
        }
        // One byte at a time.
        let singles: Vec<&[u8]> = bytes.chunks(1).collect();
        assert_eq!(written(&singles), expected.as_bytes());
    }

    #[test]
    fn a_lone_c2_at_the_end_is_not_lost() {
        assert_eq!(written(&[b"a\xc2"]), b"a\xc2");
    }

    #[test]
    fn a_lead_byte_that_starts_no_sequence_does_not_swallow_what_follows() {
        // E2 leads U+2028, but C2 80 is not its continuation, so C2 80 is
        // U+0080 and is escaped.
        assert_eq!(written(&[b"\xe2\xc2\x80"]), b"\xe2\\u0080");
        // The same, with E2 held across the write boundary.
        assert_eq!(written(&[b"\xe2", b"\xc2\x80"]), b"\xe2\\u0080");
        // E2 80 then A: not a sequence, so the bytes go out as they came.
        assert_eq!(written(&[b"\xe2\x80", b"A"]), b"\xe2\x80A");
        // A partial sequence still held at shutdown is written as it came.
        assert_eq!(written(&[b"x\xe2\x80"]), b"x\xe2\x80");
    }

    #[test]
    fn framed_write_does_not_replay_a_frame_after_a_recoverable_output_error() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut framed = FramedWrite::new(
                EscapeControls::new(InterruptedAfterPrefix::default()),
                LinesCodec::new(),
            );

            let error = framed.send("{}".to_owned()).await.unwrap_err();
            match error {
                tokio_util::codec::LinesCodecError::Io(error) => {
                    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
                }
                tokio_util::codec::LinesCodecError::MaxLineLengthExceeded => {
                    panic!("expected the injected I/O error, got a line length error");
                }
            }

            framed.send("[]".to_owned()).await.unwrap();
            assert_eq!(framed.into_inner().inner.output, b"{}\n[]\n");
        });
    }

    #[test]
    fn a_persistent_output_error_is_reported_on_every_flush() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let mut output = EscapeControls::new(BrokenPipeWriter);
            output.write_all(b"frame").await.unwrap();
            assert_eq!(
                output.flush().await.unwrap_err().kind(),
                io::ErrorKind::BrokenPipe
            );
            assert_eq!(
                output.flush().await.unwrap_err().kind(),
                io::ErrorKind::BrokenPipe
            );
        });
    }
}
