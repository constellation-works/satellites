//! An output that escapes every control character the SDK leaves raw.
//!
//! The SDK serializes each frame itself, with `serde_json`, which escapes
//! only U+0000 to U+001F. DEL (U+007F) and the C1 controls (U+0080 to
//! U+009F) come out as they are, and a client that shows or logs a frame
//! shows them as terminal control. [`EscapeControls`] sits between the SDK
//! and the real output and writes them as `\u007f` and `\u0080` to `\u009f`.
//!
//! The rewrite is on bytes and needs no parsing: frames are UTF-8 JSON, so
//! the byte 0x7F and the two-byte sequence `C2 80` to `C2 9F` can only be
//! those code points, and none of them is JSON syntax, so they can only sit
//! inside a string, where the escape reads back as the same character. Every
//! other byte passes through unchanged. A `C2` that ends one write is held
//! until the next write says what follows it.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};
use tokio::io::AsyncWrite;

/// `inner`, with DEL and the C1 controls written as `\u00XX` escapes.
pub(crate) struct EscapeControls<W> {
    inner: W,
    /// Bytes accepted from the SDK, rewritten, and not yet written to `inner`.
    pending: Vec<u8>,
    /// How much of `pending` `inner` has taken.
    sent: usize,
    /// The last write ended in `C2`, which is not yet part of `pending`.
    held: bool,
}

impl<W> EscapeControls<W> {
    pub(crate) fn new(inner: W) -> Self {
        Self {
            inner,
            pending: Vec::new(),
            sent: 0,
            held: false,
        }
    }

    /// Rewrite `bytes` onto `pending`.
    fn rewrite(&mut self, bytes: &[u8]) {
        let mut at = 0;
        if self.held {
            self.held = false;
            match bytes.first() {
                Some(&second @ 0x80..=0x9f) => {
                    self.escape(second);
                    at = 1;
                }
                _ => self.pending.push(0xc2),
            }
        }
        while let Some(&byte) = bytes.get(at) {
            at += 1;
            match byte {
                0x7f => self.escape(byte),
                0xc2 => match bytes.get(at) {
                    Some(&second @ 0x80..=0x9f) => {
                        self.escape(second);
                        at += 1;
                    }
                    Some(_) => self.pending.push(byte),
                    None => self.held = true,
                },
                _ => self.pending.push(byte),
            }
        }
    }

    /// `\u00XX` for the code point `code`, in lowercase hex like `serde_json`.
    fn escape(&mut self, code: u8) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        self.pending.extend_from_slice(b"\\u00");
        self.pending.push(HEX[usize::from(code >> 4)]);
        self.pending.push(HEX[usize::from(code & 0xf)]);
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
        if this.held {
            // A lone `C2` is not UTF-8, so no frame ends this way; it goes
            // out as it came rather than being lost.
            this.held = false;
            this.pending.push(0xc2);
        }
        ready!(this.poll_drain(cx))?;
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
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
        let text = "a\u{7f}b\u{80}c\u{85}d\u{9f}e \u{7e}\u{a0}\u{c2}é\u{1b}\u{2028}\"\\\n";
        let expected = "a\\u007fb\\u0080c\\u0085d\\u009fe \u{7e}\u{a0}\u{c2}é\u{1b}\u{2028}\"\\\n";
        assert_eq!(written(&[text.as_bytes()]), expected.as_bytes());
        let plain = "{\"a\":\"é \u{a0} \u{1b}\"}\n";
        assert_eq!(written(&[plain.as_bytes()]), plain.as_bytes());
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
    fn a_lone_c2_at_the_end_is_not_lost() {
        assert_eq!(written(&[b"a\xc2"]), b"a\xc2");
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
