//! The log file: appended under its own lock, read within a cap.

use cw_fs::{Cap, Lock};
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::line::{DecodedLine, Phase, Record, Status, TailScope, decode, encode, newest_format};
use crate::error::Error;
use crate::error::Result;

/// The audit log's name under the data directory.
pub const FILE: &str = "audit.jsonl";

/// The audit log's lock file under the data directory. It is never a
/// program's own lock file.
pub const LOCK_FILE: &str = ".audit.lock";

/// The longest line an append writes, its line break included.
const LINE_MAX: u64 = 64 * 1024;

/// How much of the log's end an append reads to find its newest line: room
/// for one torn line of the maximum length and the whole line of the maximum
/// length before it, so a torn line never hides the line it follows.
const TAIL: u64 = 2 * LINE_MAX;

/// The audit log of one private data directory. Both reads and appends
/// validate the root and its Unix ancestors through [`cw_fs::dir::private_root`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuditLog {
    root: PathBuf,
}

impl AuditLog {
    /// The log in the data directory `root`. Nothing is touched until a line
    /// is appended or read.
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The data directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/audit.jsonl`.
    #[must_use]
    pub fn path(&self) -> PathBuf {
        self.root.join(FILE)
    }

    /// `<root>/.audit.lock`.
    #[must_use]
    pub fn lock_path(&self) -> PathBuf {
        self.root.join(LOCK_FILE)
    }

    /// Append `record` as one standalone line in the newest format. This
    /// creates the data directory `0700` and the log `0600` when absent and
    /// waits up to `wait` for the audit lock so lines never interleave.
    ///
    /// Under the lock it reads the log's last 128 KiB first. A log whose
    /// newest line is in a format newer than this build writes is refused,
    /// so an older build never mixes its lines into a newer log; so is a log
    /// whose newest line cannot be found in that tail. A torn last line is
    /// closed with a line break before the record, so the record stays whole.
    /// The tail holds a torn line of the maximum length after a whole one of
    /// the maximum length. A second tear before any whole line follows a long
    /// torn one can fill it, and the log is then refused.
    ///
    /// # Errors
    ///
    /// [`crate::Error::NewerLog`] or [`crate::Error::UnknownLog`] when the
    /// log is refused as above;
    /// [`crate::Error::Fs`] when the directory or the log is refused or a
    /// step fails, including the lock still held at the deadline;
    /// [`crate::Error::Encode`] when the line cannot be encoded or is longer
    /// than 64 KiB, its line break included.
    pub fn append(&self, record: &Record, wait: Duration) -> Result<()> {
        self.append_phase(record, &Phase::Standalone, wait)
    }

    pub(super) fn append_phase(
        &self,
        record: &Record,
        phase: &Phase,
        wait: Duration,
    ) -> Result<()> {
        self.append_lines(&[(record, phase)], wait)
    }

    /// Append every line in `lines`, in order, in one append under one hold
    /// of the lock. An empty slice touches nothing.
    pub(super) fn append_lines(&self, lines: &[(&Record, &Phase)], wait: Duration) -> Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let mut encoded = Vec::new();
        for (record, phase) in lines {
            let line = encode(record, phase)?;
            // A longer line, or its torn start, could leave no whole line in
            // the tail the next append reads, and so stop every later append.
            if u64::try_from(line.len()).unwrap_or(u64::MAX) > LINE_MAX {
                return Err(Error::Encode(serde::ser::Error::custom(format!(
                    "an audit line may hold at most {LINE_MAX} bytes"
                ))));
            }
            encoded.extend_from_slice(&line);
        }
        let root = cw_fs::dir::private_root(&self.root, true)?.ok_or_else(|| cw_fs::Error::Io {
            action: "open audit directory",
            path: self.root.clone(),
            source: std::io::ErrorKind::NotFound.into(),
        })?;
        let _lock = Lock::acquire(&root.join(LOCK_FILE), "audit append", wait)?;
        let path = root.join(FILE);
        let mut bytes = Vec::with_capacity(encoded.len() + 1);
        if cw_fs::inspect_file(&path)? {
            // One byte past the window tells a file of exactly TAIL bytes,
            // read whole, from the cut end of a longer one.
            let tail = cw_fs::read_tail(&path, Cap::bytes(TAIL + 1))?;
            let whole_file = u64::try_from(tail.len()).unwrap_or(u64::MAX) <= TAIL;
            check_newest(&path, &tail, whole_file)?;
            // A torn last line (a crash or short write mid-append) is closed,
            // so this record starts a line of its own instead of being
            // joined to it.
            if tail.last().is_some_and(|&byte| byte != b'\n') {
                bytes.push(b'\n');
            }
        }
        bytes.extend_from_slice(&encoded);
        cw_fs::append(&path, &bytes)?;
        Ok(())
    }

    /// Audited commands in start order, provided the file holds at most
    /// `cap` bytes. An absent log has no records. Each start is paired with
    /// its outcome by ID. A start without an outcome has [`Status::Unknown`]
    /// and keeps the target its started line carried (the subject the app
    /// resolved before the command ran); the outcome line's target replaces it
    /// when there is one.
    ///
    /// A malformed or unsupported line, a second start with the same
    /// pending ID, or an outcome without a matching start is returned as
    /// a line error while the rest are read. So is an outcome whose command
    /// differs from its start's, or whose status is unknown; its start stays
    /// [`Status::Unknown`]. The reader skips blank lines
    /// and an unterminated last line. Reading takes no lock because an
    /// append writes the line and its terminator together.
    ///
    /// # Errors
    ///
    /// [`crate::Error::Fs`] when the log is refused, larger than `cap`, or
    /// cannot be read. Per line, [`crate::Error::Corrupt`] or
    /// [`crate::Error::NewerFormat`].
    pub fn read(&self, cap: Cap) -> Result<Vec<Result<Record>>> {
        let Some(root) = cw_fs::dir::private_root(&self.root, false)? else {
            return Ok(Vec::new());
        };
        let path = root.join(FILE);
        if !cw_fs::inspect_file(&path)? {
            return Ok(Vec::new());
        }
        let bytes = cw_fs::read(&path, cap)?;
        let whole = match bytes.iter().rposition(|&byte| byte == b'\n') {
            Some(end) => &bytes[..=end],
            None => &[][..],
        };
        let mut records = Vec::new();
        let mut starts = HashMap::new();
        for (index, line) in whole.split(|&byte| byte == b'\n').enumerate() {
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let number = index + 1;
            match decode(&path, number, line) {
                Ok(DecodedLine {
                    phase: Phase::Standalone,
                    record,
                }) => records.push(Ok(record)),
                Ok(DecodedLine {
                    phase: Phase::Started { id },
                    mut record,
                }) => match starts.entry(id) {
                    Entry::Vacant(start) => {
                        start.insert(records.len());
                        record.status = Status::Unknown;
                        record.error_code = None;
                        record.duration_ms = None;
                        records.push(Ok(record));
                    }
                    Entry::Occupied(_) => {
                        records.push(Err(invalid_pair(&path, number, "duplicate start ID")));
                    }
                },
                Ok(DecodedLine {
                    phase: Phase::Outcome { id },
                    record,
                }) => {
                    if let Err(message) = pair(&mut records, &mut starts, &id, record) {
                        records.push(Err(invalid_pair(&path, number, message)));
                    }
                }
                Err(error) => records.push(Err(error)),
            }
        }
        Ok(records)
    }
}

/// Complete the pending start `id` with its outcome `record`, or say why the
/// two do not pair and leave the start pending.
fn pair(
    records: &mut [Result<Record>],
    starts: &mut HashMap<String, usize>,
    id: &str,
    mut record: Record,
) -> std::result::Result<(), &'static str> {
    let unmatched = "outcome has no matching start";
    let start = *starts.get(id).ok_or(unmatched)?;
    let Some(Ok(started)) = records.get_mut(start) else {
        return Err(unmatched);
    };
    if record.command != started.command {
        return Err("outcome does not match its start");
    }
    if record.status == Status::Unknown {
        return Err("outcome has no result");
    }
    record.target = record.target.or_else(|| started.target.take());
    *started = record;
    starts.remove(id);
    Ok(())
}

fn invalid_pair(path: &Path, line: usize, message: &str) -> Error {
    Error::Corrupt {
        path: path.to_path_buf(),
        line,
        source: serde::de::Error::custom(message),
    }
}

/// Refuse to append to the log at `path` whose last bytes are `tail` when
/// its newest line with a readable format is in a newer format, or when no
/// such line is in a tail cut from a longer file.
fn check_newest(path: &std::path::Path, tail: &[u8], whole_file: bool) -> Result<()> {
    match newest_format(tail, TailScope::of(whole_file)) {
        Ok(Some(found)) if found > super::FORMAT => Err(Error::NewerLog {
            path: path.to_path_buf(),
            found,
            supported: super::FORMAT,
        }),
        Ok(_) => Ok(()),
        Err(()) => Err(Error::UnknownLog {
            path: path.to_path_buf(),
            tail: TAIL,
        }),
    }
}
