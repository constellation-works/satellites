//! Single-pass percent spellings with source positions for each decoded byte.

mod build;
mod decoded;

use aho_corasick::automaton::StateID;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;

use crate::Error;

// A position counts tokens back from the current end. A match may start at
// either hex digit inside its first token. Larger positions start earlier.
#[derive(Clone, Copy, Default, Eq, Ord, PartialEq, PartialOrd)]
struct Position {
    back: usize,
    skip: std::cmp::Reverse<usize>,
}

impl Position {
    fn new(back: usize, skip: usize) -> Self {
        Self {
            back,
            skip: std::cmp::Reverse(skip),
        }
    }
}

struct Row {
    next: Vec<usize>,
    pending: Position,
    output: Option<(Position, usize)>,
}

pub(crate) struct PercentMatcher {
    decoded: decoded::Decoded,
    rows: Vec<Row>,
    plain: [usize; 256],
    encoded: Box<[Option<usize>; 1024]>,
    nibbles: u16,
    names: Vec<String>,
    longest: usize,
}

impl PercentMatcher {
    pub(crate) fn new(raw: &BTreeMap<String, String>) -> Result<Self, Error> {
        build::compile(raw)
    }

    pub(crate) fn longest(&self) -> usize {
        self.longest
    }

    pub(crate) fn find<'a>(&'a self, bytes: &[u8], mut visit: impl FnMut(Range<usize>, &'a str)) {
        if self.longest == 0 || !bytes.contains(&b'%') {
            return;
        }
        let mut state = PercentState::default();
        let mut last_escape = None;
        for (offset, &byte) in bytes.iter().enumerate() {
            if byte == b'%' {
                last_escape = Some(offset);
            }
            self.step(&mut state, bytes, offset, |span, name| {
                if last_escape.is_some_and(|at| at >= span.start) {
                    visit(span, name);
                }
            });
        }
    }

    pub(crate) fn step<'a>(
        &'a self,
        state: &mut PercentState,
        bytes: &[u8],
        offset: usize,
        mut visit: impl FnMut(Range<usize>, &'a str),
    ) {
        if self.longest == 0 {
            return;
        }
        let byte = bytes[offset];
        let mut token = byte;
        let mut symbol = self.plain[usize::from(byte)];
        // Keep reporting literal matches ending at '%' or its first digit.
        // Only a complete, relevant escape replaces those two tentative steps.
        let mut start = offset;
        if offset >= 2
            && bytes[offset - 2] == b'%'
            && let Some(index) = escape(bytes[offset - 1], byte)
            && let Some(column) = self.encoded[index]
        {
            symbol = column;
            token = index.to_le_bytes()[0];
            state.history.truncate(state.history.len() - 2);
            start -= 2;
        }
        let sid = self
            .decoded
            .advance(state.history.back().map(|entry| entry.sid), token);
        let from = state.history.back().map_or(0, |entry| entry.row);
        let row = self.rows[from].next[symbol];
        state.history.push_back(Entry {
            start: state.base.wrapping_add(start),
            sid,
            width: self.decoded.prefix(token, byte),
            row,
        });
        // Allow two windows so a short push can roll back without a copy.
        if state.history.len() > 2 * self.window() {
            state.history.pop_front();
        }
        self.decoded
            .report(state, sid, &bytes[..=offset], |span, name| {
                visit(span, &self.names[name])
            });
        if let Some((pos, name)) = self.rows[row].output {
            visit(state.start(pos, 0)..offset + 1, &self.names[name]);
        }
    }

    pub(crate) fn safe(&self, state: &PercentState, bytes: &[u8]) -> usize {
        if self.longest == 0 {
            return bytes.len();
        }
        let mut safe = self.prefix(state, 0, bytes.len());
        let partial = match bytes {
            [.., b'%'] => 1,
            [.., b'%', high]
                if hex(*high).is_some_and(|nibble| self.nibbles & (1 << nibble) != 0) =>
            {
                2
            }
            _ => return safe,
        };
        safe = safe.min(self.prefix(state, partial, bytes.len() - partial));
        safe
    }

    // One entry per value byte plus two tentative escape bytes.
    pub(crate) fn window(&self) -> usize {
        self.longest / 3 + 2
    }

    fn prefix(&self, state: &PercentState, skip: usize, end: usize) -> usize {
        let Some(entry) = state.history.iter().rev().nth(skip) else {
            return end;
        };
        let width = entry.width.min(state.history.len() - skip);
        let pos = self.rows[entry.row].pending.max(Position::new(width, 0));
        if pos.back == 0 {
            end
        } else {
            // A conservative width can extend into an already released
            // part of the first token. Keep the entire retained prefix.
            let start = state.start(pos, skip);
            if start <= end { start } else { 0 }
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    start: usize,
    sid: StateID,
    width: usize,
    row: usize,
}

#[derive(Default)]
pub(crate) struct PercentState {
    // Wrapping absolute positions let the stream commit without rebasing every entry.
    base: usize,
    history: VecDeque<Entry>,
}

impl PercentState {
    // A short chunk can replace at most two old entries. Only a chunk
    // larger than the previous window can evict its front as well.
    pub(crate) fn checkpoint(&self, chunk: usize, window: usize) -> impl FnOnce(&mut Self) + use<> {
        let backup = (chunk > window).then(|| self.history.clone());
        let len = self.history.len().saturating_sub(2);
        let tail = [
            self.history.get(len).copied(),
            self.history.get(len + 1).copied(),
        ];
        move |state| {
            if let Some(history) = backup {
                state.history = history;
            } else {
                state.history.truncate(len);
                state.history.extend(tail.into_iter().flatten());
            }
            state.trim();
        }
    }

    fn start(&self, pos: Position, skip: usize) -> usize {
        let entry = self.history[self.history.len() - skip - pos.back];
        entry.start.wrapping_add(pos.skip.0).wrapping_sub(self.base)
    }

    pub(crate) fn release(&mut self, cut: usize, len: usize, window: usize) {
        if cut == len {
            self.history.clear();
        } else {
            // A retained match may start inside the first token.
            while self.history.len() > window
                || self
                    .history
                    .get(1)
                    .is_some_and(|next| next.start.wrapping_sub(self.base) <= cut)
            {
                self.history.pop_front();
            }
        }
        self.base = self.base.wrapping_add(cut);
        self.trim();
    }

    fn trim(&mut self) {
        if self.history.capacity() / 4 > self.history.len().max(64) {
            self.history.shrink_to_fit();
        }
    }
}

// Index each hex case separately. A digit may also participate in a literal match.
fn escape(high: u8, low: u8) -> Option<usize> {
    Some(
        (hex(high)? << 4)
            | hex(low)?
            | (usize::from(high.is_ascii_lowercase()) << 8)
            | (usize::from(low.is_ascii_lowercase()) << 9),
    )
}

fn hex(byte: u8) -> Option<usize> {
    match byte {
        b'0'..=b'9' => Some(usize::from(byte - b'0')),
        b'A'..=b'F' => Some(usize::from(byte - b'A' + 10)),
        b'a'..=b'f' => Some(usize::from(byte - b'a' + 10)),
        _ => None,
    }
}
