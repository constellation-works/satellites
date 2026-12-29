//! A second state of the shared index reads single-layer percent escapes.

use aho_corasick::automaton::StateID;
use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;

use super::{Matcher, Roles};
use crate::Error;

#[derive(Default)]
pub(super) struct Spellings {
    full: Option<String>,
    digits: BTreeMap<Vec<u8>, String>,
}

pub(crate) struct Percent {
    prefixes: [usize; 256],
    nibbles: u16,
    pub(super) literal: bool,
    window: usize,
}

impl Percent {
    pub(super) fn new<'a>(
        raw: &'a BTreeMap<String, String>,
        keys: &mut BTreeMap<&'a str, Roles>,
    ) -> Result<Self, Error> {
        let mut result = Self {
            prefixes: [0; 256],
            nibbles: 0,
            literal: false,
            window: 0,
        };
        for (value, name) in raw {
            result.window = result.window.max(value.len());
            result.literal |= value.contains('%');
            for (offset, byte) in value.bytes().enumerate() {
                result.nibbles |= 1 << (byte >> 4);
                if offset + 1 < value.len() {
                    let width = &mut result.prefixes[usize::from(byte)];
                    *width = (*width).max(offset + 1);
                }
            }
            keys.entry(value).or_default().percent.full = Some(name.clone());
            // The first one or two literal digits can lie inside a preceding
            // escape. Spans wholly inside it are already raw matches.
            for count in 1..=2 {
                if count >= value.len() || !value.as_bytes()[count - 1].is_ascii_hexdigit() {
                    break;
                }
                keys.entry(&value[count..])
                    .or_default()
                    .percent
                    .digits
                    .insert(value.as_bytes()[..count].to_vec(), name.clone());
            }
        }
        result.window.checked_mul(3).ok_or(Error::Matcher)?;
        Ok(result)
    }

    pub(crate) fn longest(&self) -> usize {
        self.window * 3
    }

    // Hold at most two undecided bytes. With no literal percent in the
    // dictionary, an impossible high nibble can be released immediately.
    pub(crate) fn waiting(&self, input: &[u8]) -> usize {
        match input {
            [.., b'%'] if self.window != 0 => 1,
            [.., b'%', high]
                if hex(*high)
                    .is_some_and(|digit| self.literal || self.nibbles & (1 << digit) != 0) =>
            {
                2
            }
            _ => 0,
        }
    }

    pub(crate) fn window(&self) -> usize {
        self.window
    }
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    sid: Option<StateID>,
    since: usize,
    width: usize,
}

#[derive(Default)]
pub(crate) struct PercentState {
    cursor: Cursor,
    // Wrapping absolute positions survive a stream commit without rebasing.
    base: usize,
    starts: VecDeque<usize>,
}

impl PercentState {
    pub(crate) fn checkpoint(
        &self,
        incoming: usize,
        window: usize,
    ) -> impl FnOnce(&mut Self) + use<> {
        let cursor = self.cursor;
        let len = self.starts.len();
        // Only a push longer than the window can evict old entries before
        // commit. Copy cost in that case is bounded by the incoming bytes.
        let backup = (incoming > window).then(|| self.starts.clone());
        move |state| {
            state.cursor = cursor;
            if let Some(starts) = backup {
                state.starts = starts;
            } else {
                state.starts.truncate(len);
            }
        }
    }

    pub(crate) fn safe(&self, end: usize) -> usize {
        let width = self.cursor.width.min(self.starts.len());
        if width == 0 { end } else { self.start(width) }
    }

    fn start(&self, length: usize) -> usize {
        self.starts[self.starts.len() - length].wrapping_sub(self.base)
    }

    pub(crate) fn release(&mut self, cut: usize, window: usize) {
        while self.starts.len() > window
            || self
                .starts
                .front()
                .is_some_and(|pos| pos.wrapping_sub(self.base) < cut)
        {
            self.starts.pop_front();
        }
        self.base = self.base.wrapping_add(cut);
    }

    pub(crate) fn step<'a>(
        &mut self,
        matcher: &'a Matcher,
        before: StateID,
        input: &[u8],
        token: Token,
        mut visit: impl FnMut(Range<usize>, &'a str),
    ) {
        let config = &matcher.percent;
        if config.window == 0 {
            return;
        }
        self.starts.push_back(self.base.wrapping_add(token.start));
        if self.starts.len() > 2 * config.window {
            self.starts.pop_front();
        }
        if token.end - token.start == 3 {
            self.cursor.since = 0;
        } else if self.cursor.sid.is_none() || self.cursor.since + 1 >= config.window {
            self.cursor = Cursor {
                width: config.prefixes[usize::from(token.byte)],
                ..Cursor::default()
            };
            return;
        } else {
            self.cursor.since += 1;
        }
        let sid = matcher.advance(self.cursor.sid.unwrap_or(before), token.byte);
        self.cursor.sid = Some(sid);
        self.cursor.width = config.prefixes[usize::from(token.byte)];
        // If the next match starts at a digit inside this token, keep it.
        if self.cursor.since == 0 && config.prefixes[usize::from(input[token.end - 1])] > 0 {
            self.cursor.width = self.cursor.width.max(1);
        }
        #[cfg(test)]
        count(1);
        for (length, roles) in matcher.matches(sid) {
            #[cfg(test)]
            count(2);
            if length <= self.cursor.since || length > self.starts.len() {
                continue;
            }
            let start = self.start(length);
            let spelling = &roles.percent;
            if let Some(name) = &spelling.full {
                visit(start..token.end, name);
            }
            if !spelling.digits.is_empty()
                && start >= 3
                && input[start - 3] == b'%'
                && input[start - 2..start].iter().all(u8::is_ascii_hexdigit)
            {
                for width in 1..=2 {
                    if let Some(name) = spelling.digits.get(&input[start - width..start]) {
                        visit(start - width..token.end, name);
                    }
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Token {
    pub(crate) start: usize,
    pub(crate) end: usize,
    byte: u8,
}

impl Token {
    pub(crate) fn at(input: &[u8], start: usize) -> Self {
        if let [b'%', high, low, ..] = &input[start..]
            && let (Some(hi), Some(lo)) = (hex(*high), hex(*low))
        {
            return Self {
                start,
                end: start + 3,
                byte: hi << 4 | lo,
            };
        }
        Self {
            start,
            end: start + 1,
            byte: input[start],
        }
    }
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
// Raw transitions, decoded transitions, decoded outputs, raw outputs.
thread_local! {
    static COUNTS: std::cell::Cell<[usize; 4]> = const { std::cell::Cell::new([0; 4]) };
}

#[cfg(test)]
pub(super) fn count(index: usize) {
    COUNTS.with(|counter| {
        let mut counts = counter.get();
        counts[index] += 1;
        counter.set(counts);
    });
}

#[test]
fn transitions_and_conditional_reports_are_separate_costs() {
    for length in [64, 512, 4096] {
        let value = format!("{}b", "a".repeat(length));
        let filter = crate::Redactor::builder()
            .value("fixture", &value)
            .build()
            .unwrap();
        for (unit, steps) in [("a", 0), ("%61", 8192)] {
            let input = unit.repeat(8192);
            COUNTS.set([0; 4]);
            assert!(filter.scan(&input).is_empty());
            assert_eq!(COUNTS.get(), [input.len(), steps, 0, 0]);
        }
    }
    let mut builder = crate::Redactor::builder();
    for length in 1..=80 {
        builder = builder.value("suffix", &format!("1{}", "g".repeat(length)));
    }
    let filter = builder.build().unwrap();
    COUNTS.set([0; 4]);
    assert!(filter.scan(&"%67".repeat(100)).is_empty());
    let candidates = (1..=80).sum::<usize>() + 20 * 80;
    assert_eq!(COUNTS.get(), [300, 100, candidates, 0]);
    COUNTS.set([0; 4]);
    assert!(filter.scan(&"g".repeat(100)).is_empty());
    assert_eq!(COUNTS.get(), [100, 0, 0, candidates]);
}
