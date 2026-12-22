//! Reading one pipe on its own thread, within a cap.

use std::io::{self, ErrorKind, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use super::{Cap, Captured, Overflow};

/// How much one read takes from the pipe.
const CHUNK: usize = 8192;

/// A pipe being read on its own thread. What it read so far is shared, so a
/// reader that never reaches end of file still gives its prefix.
///
/// Collecting or dropping this value takes the capture, after which a thread
/// still reading stores nothing: under [`Overflow::Truncate`] it reads
/// on and discards, and under [`Overflow::Kill`] it stops and closes the
/// pipe.
pub(super) struct Reader {
    cap: Cap,
    /// `None` once taken.
    pub(super) captured: Arc<Mutex<Option<Captured>>>,
    done: Receiver<()>,
}

impl Reader {
    /// Read `pipe` until end of file, keeping at most `cap.limit()` bytes.
    /// Past the cap under [`Overflow::Kill`] it stops and sends on `overflow`.
    pub(super) fn start<R: Read + Send + 'static>(
        mut pipe: R,
        cap: Cap,
        overflow: Sender<()>,
    ) -> io::Result<Self> {
        let captured = Arc::new(Mutex::new(Some(Captured::default())));
        let (done_tx, done) = mpsc::channel();
        let shared = Arc::clone(&captured);
        thread::Builder::new()
            .name(String::from("cw-supervise-reader"))
            .spawn(move || {
                let mut buf = [0u8; CHUNK];
                loop {
                    let count = match pipe.read(&mut buf) {
                        Ok(0) => {
                            if let Some(out) = lock(&shared).as_mut() {
                                out.complete = true;
                            }
                            break;
                        }
                        Ok(count) => count,
                        Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                        // Output may be missing: `complete` stays false.
                        Err(_) => break,
                    };
                    let mut held = lock(&shared);
                    let Some(out) = held.as_mut() else {
                        match cap.overflow() {
                            Overflow::Kill => break,
                            Overflow::Truncate => continue,
                        }
                    };
                    let room = cap.limit().saturating_sub(out.bytes.len());
                    out.bytes
                        .extend_from_slice(buf.get(..count.min(room)).unwrap_or_default());
                    if count > room {
                        out.truncated = true;
                        if cap.overflow() == Overflow::Kill {
                            out.complete = true;
                            drop(held);
                            let _ = overflow.send(());
                            break;
                        }
                    }
                }
                let _ = done_tx.send(());
            })?;
        Ok(Self {
            cap,
            captured,
            done,
        })
    }

    /// What was read, waiting for the reader until `by`. A reader still
    /// blocked on a held pipe gives its prefix with `complete: false`.
    pub(super) fn collect(self, by: Instant) -> (Cap, Captured) {
        let wait = by.saturating_duration_since(Instant::now());
        // A timeout, or a reader that died, leaves `complete` as it was set.
        let _ = self.done.recv_timeout(wait);
        let captured = lock(&self.captured).take().unwrap_or_default();
        (self.cap, captured)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        lock(&self.captured).take();
    }
}

/// The shared capture, even if a reader thread panicked holding it.
fn lock(captured: &Mutex<Option<Captured>>) -> MutexGuard<'_, Option<Captured>> {
    captured.lock().unwrap_or_else(PoisonError::into_inner)
}
