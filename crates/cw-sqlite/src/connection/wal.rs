//! The crate's own walk of a write-ahead log's frames, for
//! [`crate::Db::preflight`]: it accepts exactly the frames SQLite's recovery
//! accepts, and finds the schema versions their committed copies of the
//! first page record.
//!
//! The format is SQLite's documented write-ahead log format, version
//! 3007000. A 32-byte header, then frames of a 24-byte header and one page:
//!
//! - **Header:** magic (`0x377f0682`, or `0x377f0683` for big-endian
//!   checksums), format version, page size, checkpoint sequence, two salts,
//!   and a checksum of the first 24 bytes.
//! - **Frame:** page number, the database size in pages after a commit (zero
//!   for a frame that commits nothing), the header's two salts, and the
//!   running checksum of the log's header checksum, every frame before it,
//!   its own first 8 bytes and its page.
//!
//! A log whose magic, page size or header checksum is wrong holds no frames,
//! as SQLite treats it; a log in another format version is refused, as SQLite
//! refuses it. The walk stops at the first frame whose salts differ, whose
//! page number is zero or whose checksum does not continue the chain, and
//! counts only transactions whose commit frame it reached.

use std::io::{self, Read};

use super::deadline::Deadline;

/// The log header's size in bytes.
pub(crate) const HEADER_LEN: usize = 32;

/// A frame header's size in bytes.
const FRAME_HEADER_LEN: usize = 24;

/// The magic number, less its low bit, which says the checksum byte order.
const MAGIC: u32 = 0x377f_0682;

/// The one log format version SQLite writes and reads.
const FORMAT_VERSION: u32 = 3_007_000;

/// Where `user_version` sits in the first page: the database header's bytes
/// 60 to 63, big-endian.
const USER_VERSION_AT: usize = 60;

/// How many frames the walk reads between looks at the deadline.
const FRAMES_PER_DEADLINE_LOOK: u32 = 1024;

/// What a log's header says about the frames after it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Header {
    /// No frame counts: the log is shorter than its header, or its magic,
    /// page size or header checksum is wrong.
    NoFrames,
    /// A valid header in a format version this build does not know.
    UnknownVersion(u32),
    /// A valid header: frames may follow.
    Valid(Chain),
}

/// What a valid header fixes for every frame of its run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chain {
    /// Whether checksum words are big-endian.
    big_endian: bool,
    /// The page size, a power of two from 512 to 65536.
    page_size: usize,
    /// The header's two salts, which every frame of this run carries.
    salts: [u8; 8],
    /// The header's checksum, where the frames' running checksum starts.
    checksum: (u32, u32),
}

/// The versions the committed copies of the first page in one run of the log
/// record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Versions {
    /// The last committed first-page version before the log's final
    /// transaction: the version every reader of this log sees at least.
    pub(crate) before_final: Option<u32>,
    /// The last committed first-page version in the whole log, the final
    /// transaction's included: the most a reader can see, now or after a
    /// recovery.
    pub(crate) last: Option<u32>,
}

/// Parse the log header `bytes` (all that could be read of the first
/// [`HEADER_LEN`]).
pub(crate) fn header(bytes: &[u8]) -> Header {
    let Some(bytes) = bytes.get(..HEADER_LEN) else {
        return Header::NoFrames;
    };
    let magic = be(bytes, 0);
    let page_size = be(bytes, 8);
    if magic & !1 != MAGIC || !page_size.is_power_of_two() || !(512..=65536).contains(&page_size) {
        return Header::NoFrames;
    }
    let big_endian = magic & 1 == 1;
    let checksum = checksum(big_endian, bytes.get(..24).unwrap_or_default(), (0, 0));
    if checksum != (be(bytes, 24), be(bytes, 28)) {
        return Header::NoFrames;
    }
    // SQLite checks the version only once the checksum matched.
    let version = be(bytes, 4);
    if version != FORMAT_VERSION {
        return Header::UnknownVersion(version);
    }
    let mut salts = [0; 8];
    salts.copy_from_slice(bytes.get(16..24).unwrap_or(&[0; 8]));
    Header::Valid(Chain {
        big_endian,
        page_size: usize::try_from(page_size).unwrap_or(65536),
        salts,
        checksum,
    })
}

/// Walk the frames after a valid header, from `log` positioned just past it.
/// `None` when `deadline` passed before the walk finished.
///
/// A transaction counts once the walk reaches its commit frame. On storage
/// without power-safe overwrite SQLite pads a synced commit to a sector
/// boundary by writing its commit frame again, so a commit frame whose page
/// number, database size and page bytes equal those of the commit frame just
/// before it is a repeat, and joins that frame's transaction. The log's final
/// transaction is its last commit frame that is not a repeat, the frames of
/// its transaction before it, and every repeat after it. A real commit that
/// rewrites one page with the bytes the commit before it wrote is taken for a
/// repeat too, which can only lower [`Versions::before_final`].
pub(crate) fn walk(
    chain: Chain,
    log: &mut impl Read,
    deadline: Deadline,
) -> io::Result<Option<Versions>> {
    let mut frame_header = [0u8; FRAME_HEADER_LEN];
    let mut data = vec![0u8; chain.page_size];
    let mut running = chain.checksum;
    let mut versions = Versions::default();
    // The final transaction's first-page version, while it is the final one.
    let mut final_version: Option<u32> = None;
    // The first-page version in the frames since the last commit frame.
    let mut pending: Option<u32> = None;
    // The page number and database size of the frame just before, when it
    // was a commit frame, and its page in `previous_data`.
    let mut previous: Option<(u32, u32)> = None;
    let mut previous_data = vec![0u8; chain.page_size];
    let mut read: u32 = 0;
    loop {
        read = read.wrapping_add(1);
        if read.is_multiple_of(FRAMES_PER_DEADLINE_LOOK) && deadline.passed() {
            return Ok(None);
        }
        if !read_whole(log, &mut frame_header)? || !read_whole(log, &mut data)? {
            break;
        }
        let page = be(&frame_header, 0);
        let commit_size = be(&frame_header, 4);
        if page == 0 || frame_header.get(8..16) != Some(&chain.salts[..]) {
            break;
        }
        let next = checksum(
            chain.big_endian,
            &data,
            checksum(
                chain.big_endian,
                frame_header.get(..8).unwrap_or_default(),
                running,
            ),
        );
        if next != (be(&frame_header, 16), be(&frame_header, 20)) {
            break;
        }
        running = next;
        if page == 1 {
            pending = Some(be(&data, USER_VERSION_AT));
        }
        if commit_size == 0 {
            // A frame of a transaction whose commit is not reached yet.
            previous = None;
            continue;
        }
        let repeat = previous == Some((page, commit_size)) && previous_data == data;
        if repeat {
            // The same page as the commit frame it repeats: its version, if
            // any, is already the final transaction's.
            final_version = pending.or(final_version);
        } else {
            versions.before_final = final_version.or(versions.before_final);
            final_version = pending;
        }
        pending = None;
        versions.last = final_version.or(versions.before_final);
        previous = Some((page, commit_size));
        previous_data.copy_from_slice(&data);
    }
    Ok(Some(versions))
}

/// Fill `buf` from `log`; `false` when the log ends first.
fn read_whole(log: &mut impl Read, buf: &mut [u8]) -> io::Result<bool> {
    match log.read_exact(buf) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

/// The big-endian `u32` at `at` in `bytes`, or zero past their end.
fn be(bytes: &[u8], at: usize) -> u32 {
    let mut word = [0; 4];
    if let Some(slice) = bytes.get(at..at.saturating_add(4)) {
        word.copy_from_slice(slice);
    }
    u32::from_be_bytes(word)
}

/// SQLite's log checksum of `data` (a multiple of 8 bytes), continuing from
/// `start`, with words read in the byte order the magic names.
fn checksum(big_endian: bool, data: &[u8], start: (u32, u32)) -> (u32, u32) {
    let (mut s0, mut s1) = start;
    for pair in data.chunks_exact(8) {
        let word = |at: usize| {
            let mut bytes = [0; 4];
            bytes.copy_from_slice(pair.get(at..at + 4).unwrap_or(&[0; 4]));
            if big_endian {
                u32::from_be_bytes(bytes)
            } else {
                u32::from_le_bytes(bytes)
            }
        };
        s0 = s0.wrapping_add(word(0)).wrapping_add(s1);
        s1 = s1.wrapping_add(word(4)).wrapping_add(s0);
    }
    (s0, s1)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const PAGE: usize = 512;

    /// A log of `frames` (page number, commit size, first-page version or
    /// filler byte), with valid checksums.
    fn log(frames: &[(u32, u32, u32)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(MAGIC | 1).to_be_bytes());
        out.extend_from_slice(&FORMAT_VERSION.to_be_bytes());
        out.extend_from_slice(&u32::try_from(PAGE).unwrap().to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
        let mut sum = checksum(true, &out, (0, 0));
        out.extend_from_slice(&sum.0.to_be_bytes());
        out.extend_from_slice(&sum.1.to_be_bytes());
        for &(page, commit, value) in frames {
            let mut data = vec![0u8; PAGE];
            if page == 1 {
                data[USER_VERSION_AT..USER_VERSION_AT + 4].copy_from_slice(&value.to_be_bytes());
            } else {
                data[0] = u8::try_from(value).unwrap();
            }
            let mut head = Vec::new();
            head.extend_from_slice(&page.to_be_bytes());
            head.extend_from_slice(&commit.to_be_bytes());
            sum = checksum(true, &data, checksum(true, &head, sum));
            head.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]);
            head.extend_from_slice(&sum.0.to_be_bytes());
            head.extend_from_slice(&sum.1.to_be_bytes());
            out.extend_from_slice(&head);
            out.extend_from_slice(&data);
        }
        out
    }

    fn versions(bytes: &[u8]) -> Versions {
        let Header::Valid(chain) = header(bytes) else {
            panic!("not a valid header");
        };
        let mut rest = &bytes[HEADER_LEN..];
        walk(chain, &mut rest, Deadline::after(Duration::from_secs(5)))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn the_final_transaction_is_split_from_the_ones_before_it() {
        let found = versions(&log(&[(1, 2, 1), (2, 2, 7), (1, 2, 3)]));
        assert_eq!(found.before_final, Some(1));
        assert_eq!(found.last, Some(3));
    }

    #[test]
    fn a_repeated_commit_frame_joins_the_transaction_it_repeats() {
        let found = versions(&log(&[(1, 2, 1), (2, 2, 7), (1, 2, 3), (1, 2, 3)]));
        assert_eq!(found.before_final, Some(1));
        assert_eq!(found.last, Some(3));
    }

    #[test]
    fn frames_after_the_last_commit_are_not_counted() {
        let found = versions(&log(&[(1, 2, 1), (1, 0, 9)]));
        assert_eq!(found.before_final, None);
        assert_eq!(found.last, Some(1));
    }

    #[test]
    fn a_bad_header_holds_no_frames_and_another_version_is_named() {
        let mut bytes = log(&[(1, 2, 1)]);
        bytes[9] ^= 1;
        assert_eq!(header(&bytes), Header::NoFrames);
        assert_eq!(header(&bytes[..HEADER_LEN - 1]), Header::NoFrames);

        let mut other = log(&[]);
        other[4..8].copy_from_slice(&3_007_001u32.to_be_bytes());
        let sum = checksum(true, &other[..24], (0, 0));
        other[24..28].copy_from_slice(&sum.0.to_be_bytes());
        other[28..32].copy_from_slice(&sum.1.to_be_bytes());
        assert_eq!(header(&other), Header::UnknownVersion(3_007_001));
    }

    #[test]
    fn a_frame_with_a_broken_chain_ends_the_walk() {
        let mut bytes = log(&[(1, 2, 1), (1, 2, 5)]);
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let found = versions(&bytes);
        assert_eq!(found.last, Some(1));
    }
}
