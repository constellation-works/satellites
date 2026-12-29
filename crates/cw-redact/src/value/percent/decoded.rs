//! Sparse matching for values without a literal percent sign.

use aho_corasick::automaton::{Automaton, StateID};
use aho_corasick::nfa::contiguous::NFA;
use aho_corasick::{Anchored, MatchKind};
use std::collections::BTreeMap;
use std::ops::Range;

use super::{PercentState, Position};
use crate::Error;

// Every ordinary output is a report. Bound the additional conditional
// suffixes at any end so checking unsuccessful candidates stays linear.
const MAX_GUARDS: usize = 64;

#[derive(Default)]
struct Roles {
    full: Option<usize>,
    digits: BTreeMap<Vec<u8>, usize>,
}

pub(super) struct Decoded {
    index: NFA,
    start: StateID,
    roles: Vec<Roles>,
    prefixes: [usize; 256],
}

impl Decoded {
    pub(super) fn new(raw: &BTreeMap<String, String>) -> Result<Self, Error> {
        let mut keys = BTreeMap::<&[u8], Roles>::new();
        let mut prefixes = [0; 256];
        for (name, value) in raw.keys().enumerate() {
            if value.contains('%') {
                continue;
            }
            let bytes = value.as_bytes();
            keys.entry(bytes).or_default().full = Some(name);
            for (idx, &byte) in bytes[..bytes.len() - 1].iter().enumerate() {
                let width = &mut prefixes[usize::from(byte)];
                *width = (idx + 1).max(*width);
            }
            // A value can begin at either original hex digit in a token.
            // A spelling wholly inside one token is already a raw match.
            for length in 1..=2 {
                if length >= bytes.len() || !bytes[length - 1].is_ascii_hexdigit() {
                    break;
                }
                keys.entry(&bytes[length..])
                    .or_default()
                    .digits
                    .insert(bytes[..length].to_vec(), name);
            }
        }
        let index = NFA::builder()
            .prefilter(false)
            .match_kind(MatchKind::Standard)
            .build(keys.keys())
            .map_err(|_| Error::Matcher)?;
        let start = index
            .start_state(Anchored::No)
            .map_err(|_| Error::Matcher)?;
        // The longest matching key at any end contains all matching suffixes.
        let guarded: Vec<_> = keys.values().map(|role| !role.digits.is_empty()).collect();
        for key in keys.keys() {
            let end = key.iter().fold(start, |sid, &byte| {
                index.next_state(Anchored::No, sid, byte)
            });
            let count = (0..index.match_len(end))
                .filter(|&idx| guarded[index.match_pattern(end, idx).as_usize()])
                .take(MAX_GUARDS + 1)
                .count();
            if count > MAX_GUARDS {
                return Err(Error::Matcher);
            }
        }
        Ok(Self {
            index,
            start,
            roles: keys.into_values().collect(),
            prefixes,
        })
    }

    pub(super) fn advance(&self, previous: Option<StateID>, byte: u8) -> StateID {
        // Tentative '%' must not walk a long failure chain that a complete
        // escape will undo. No indexed key can contain that byte.
        if byte == b'%' {
            self.start
        } else {
            self.index
                .next_state(Anchored::No, previous.unwrap_or(self.start), byte)
        }
    }

    pub(super) fn prefix(&self, token: u8, last: u8) -> usize {
        let width = self.prefixes[usize::from(token)];
        width.max(usize::from(self.prefixes[usize::from(last)] > 0))
    }

    pub(super) fn report(
        &self,
        state: &PercentState,
        sid: StateID,
        input: &[u8],
        mut visit: impl FnMut(Range<usize>, usize),
    ) {
        if !self.index.is_match(sid) {
            return;
        }
        for idx in 0..self.index.match_len(sid) {
            let id = self.index.match_pattern(sid, idx);
            let role = &self.roles[id.as_usize()];
            let pos = Position::new(self.index.pattern_len(id), 0);
            let start = state.start(pos, 0);
            if let Some(name) = role.full {
                visit(start..input.len(), name);
            }
            if !role.digits.is_empty() {
                for length in 1..=2 {
                    if let Some(left) = start.checked_sub(length)
                        && let Some(&name) = role.digits.get(&input[left..start])
                    {
                        visit(left..input.len(), name);
                    }
                }
            }
        }
    }
}
