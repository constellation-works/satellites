//! Canonical text forms, base64 boundary bits, and percent-encoded matching.

use std::collections::BTreeMap;
use std::ops::Range;

use crate::Error;

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Edges {
    left: Option<(u8, u8)>,
    right: Option<(u8, u8)>,
    url: bool,
}

impl Edges {
    // Partial sextets belong to the match even though the index stores
    // only the fully determined interior.
    pub(crate) fn span_len(self, interior: usize) -> usize {
        interior + usize::from(self.left.is_some()) + usize::from(self.right.is_some())
    }

    pub(crate) fn needs_right(self) -> bool {
        self.right.is_some()
    }

    // Bound the length of a proper prefix ending in each possible byte.
    // Include mixed leading sextets and exclude the form's final symbol.
    pub(crate) fn prefixes(self, interior: &[u8], lengths: &mut [usize; 256]) {
        if self.left.is_some() {
            for &byte in if self.url { URL } else { STANDARD } {
                lengths[usize::from(byte)] = lengths[usize::from(byte)].max(1);
            }
        }
        let width = self.span_len(interior.len());
        for (index, &byte) in interior.iter().enumerate() {
            let length = index + 1 + usize::from(self.left.is_some());
            if length < width {
                let slot = &mut lengths[usize::from(byte)];
                *slot = (*slot).max(length);
            }
        }
    }

    pub(crate) fn span(self, input: &[u8], mut span: Range<usize>) -> Option<Range<usize>> {
        let alphabet = if self.url { URL } else { STANDARD };
        let matches = |byte: u8, (mask, required): (u8, u8)| {
            alphabet
                .iter()
                .position(|&symbol| symbol == byte)
                .is_some_and(|index| (index & usize::from(mask)) == usize::from(required))
        };
        if let Some(left) = self.left {
            span.start = span.start.checked_sub(1)?;
            if !matches(input[span.start], left) {
                return None;
            }
        }
        if let Some(right) = self.right {
            if !matches(*input.get(span.end)?, right) {
                return None;
            }
            span.end += 1;
        }
        Some(span)
    }
}

#[derive(Default)]
struct Node {
    edges: Vec<(u8, usize)>,
    name: Option<String>,
}

/// Byte trie matching raw values and equivalent single-pass `%HH` encodings
/// (mixed-case hex and encoded unreserved bytes) without expanding spellings.
pub(crate) struct PercentMatcher {
    root: [usize; 256],
    root_nibbles: u16,
    nodes: Vec<Node>,
    longest: usize,
}

impl PercentMatcher {
    pub(crate) fn new(raw: &BTreeMap<String, String>) -> Self {
        let mut matcher = Self {
            root: [0; 256],
            root_nibbles: 0,
            nodes: vec![Node::default()],
            longest: 0,
        };
        for (value, name) in raw {
            matcher.insert(value, name);
        }
        matcher
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.root_nibbles == 0
    }

    pub(crate) fn longest(&self) -> usize {
        self.longest
    }

    pub(crate) fn release(&self, state: &mut PercentState, len: usize, cut: usize, bytes: &[u8]) {
        if self.is_empty() {
            return;
        }
        if cut == len {
            for slot in &mut state.slots {
                slot.clear();
            }
            return;
        }
        for cursor in &mut state.slots[0] {
            debug_assert!(cursor.1 >= cut);
            cursor.1 -= cut;
        }
        if len > cut && bytes[len - cut - 1] == b'%' {
            for cursor in &mut state.slots[1] {
                debug_assert!(cursor.1 >= cut);
                cursor.1 -= cut;
            }
        } else {
            state.slots[1].clear();
        }
        if len >= 2
            && len - 2 >= cut
            && bytes[len - cut - 2] == b'%'
            && let Some(high) = hex_digit(bytes[len - cut - 1])
        {
            state.slots[2].retain_mut(|cursor| {
                if self.node_has_nibble(cursor.0, high) {
                    debug_assert!(cursor.1 >= cut);
                    cursor.1 -= cut;
                    true
                } else {
                    false
                }
            });
        } else {
            state.slots[2].clear();
        }
    }

    pub(crate) fn safe(&self, state: &PercentState, bytes: &[u8]) -> usize {
        let len = bytes.len();
        if self.is_empty() {
            return len;
        }
        let mut safe = len;
        for &(_, start) in &state.slots[0] {
            safe = safe.min(start);
        }
        if len >= 1 && bytes[len - 1] == b'%' {
            safe = safe.min(len - 1);
            for &(_, start) in &state.slots[1] {
                safe = safe.min(start);
            }
        }
        if len >= 2
            && bytes[len - 2] == b'%'
            && let Some(high) = hex_digit(bytes[len - 1])
        {
            if (self.root_nibbles & (1u16 << high)) != 0 {
                safe = safe.min(len - 2);
            }
            for &(node, start) in &state.slots[2] {
                if self.node_has_nibble(node, high) {
                    safe = safe.min(start);
                }
            }
        }
        safe
    }

    pub(crate) fn step<'a>(
        &'a self,
        state: &mut PercentState,
        bytes: &[u8],
        offset: usize,
        mut visit: impl FnMut(Range<usize>, &'a str),
    ) {
        if self.is_empty() {
            return;
        }
        state.slots.rotate_right(1);
        let [next, prev1, ..] = &mut state.slots;
        let prev2 = std::mem::take(next);
        next.clear();
        let byte = bytes[offset];
        let end = offset + 1;
        let mut push = |node: usize, start: usize| {
            if let Some(name) = self.nodes[node].name.as_deref() {
                visit(start..end, name);
            }
            if !self.nodes[node].edges.is_empty() {
                insert_cursor(next, node, start);
            }
        };
        if let Some(child) = self.step_root(byte) {
            push(child, offset);
        }
        for &(node, start) in prev1.iter() {
            if let Some(child) = self.step_node(node, byte) {
                push(child, start);
            }
        }
        if offset >= 2
            && bytes[offset - 2] == b'%'
            && let Some(high) = hex_digit(bytes[offset - 1])
            && let Some(low) = hex_digit(byte)
        {
            let decoded = (high << 4) | low;
            let start_root = offset - 2;
            if let Some(child) = self.step_root(decoded) {
                push(child, start_root);
            }
            for &(node, start) in &prev2 {
                if let Some(child) = self.step_node(node, decoded) {
                    push(child, start);
                }
            }
        }
    }

    fn node_has_nibble(&self, node: usize, high: u8) -> bool {
        self.nodes[node]
            .edges
            .iter()
            .any(|&(byte, _)| byte >> 4 == high)
    }

    fn step_node(&self, node: usize, byte: u8) -> Option<usize> {
        let edges = &self.nodes[node].edges;
        if edges.len() <= 4 {
            edges
                .iter()
                .find_map(|&(key, child)| (key == byte).then_some(child))
        } else {
            edges
                .binary_search_by_key(&byte, |&(key, _)| key)
                .ok()
                .map(|index| edges[index].1)
        }
    }

    fn step_root(&self, byte: u8) -> Option<usize> {
        let child = self.root[usize::from(byte)];
        (child != 0).then_some(child)
    }

    fn insert(&mut self, value: &str, name: &str) {
        self.longest = self.longest.max(value.len().saturating_mul(3));
        let mut node = 0;
        for byte in value.bytes() {
            if node == 0 {
                let slot = usize::from(byte);
                if self.root[slot] == 0 {
                    let child = self.nodes.len();
                    self.nodes.push(Node::default());
                    self.root[slot] = child;
                    self.root_nibbles |= 1u16 << (byte >> 4);
                }
                node = self.root[slot];
            } else {
                let next = match self.nodes[node]
                    .edges
                    .binary_search_by_key(&byte, |&(key, _)| key)
                {
                    Ok(index) => self.nodes[node].edges[index].1,
                    Err(index) => {
                        let child = self.nodes.len();
                        self.nodes.push(Node::default());
                        self.nodes[node].edges.insert(index, (byte, child));
                        child
                    }
                };
                node = next;
            }
        }
        self.nodes[node].name = Some(name.to_owned());
    }
}

/// Active `(node, min_start)` cursors at the last three byte offsets:
/// `slots[0]` at `len`, `slots[1]` at `len - 1`, `slots[2]` at `len - 2`.
#[derive(Clone, Default)]
pub(crate) struct PercentState {
    slots: [Vec<(usize, usize)>; 3],
}

pub(crate) fn visit(value: &str, mut add: impl FnMut(String, Edges)) -> Result<(), Error> {
    add(value.to_owned(), Edges::default());
    for quoted in [
        serde_json::to_string(value).map_err(|_| Error::Matcher)?,
        format!("{value:?}"),
    ] {
        add(quoted[1..quoted.len() - 1].to_owned(), Edges::default());
    }
    for url in [false, true] {
        for offset in [0, 2, 4] {
            base64(value.as_bytes(), offset, url, &mut add);
        }
    }
    Ok(())
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        _ => None,
    }
}

fn insert_cursor(cursors: &mut Vec<(usize, usize)>, node: usize, start: usize) {
    match cursors.binary_search_by_key(&node, |&(existing, _)| existing) {
        Ok(index) => {
            let slot = &mut cursors[index].1;
            *slot = (*slot).min(start);
        }
        Err(index) => cursors.insert(index, (node, start)),
    }
}

// Index only sextets entirely supplied by the value. Check the mixed
// sextets separately so neither adjoining byte needs to be guessed.
fn base64(bytes: &[u8], offset: u8, url: bool, add: &mut impl FnMut(String, Edges)) {
    let alphabet = if url { URL } else { STANDARD };
    let mut encoded = String::new();
    let mut bits = offset;
    let mut buffer = 0u16;
    let mut edges = Edges {
        url,
        ..Edges::default()
    };
    for (index, &byte) in bytes.iter().enumerate() {
        buffer = (buffer << 8) | u16::from(byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            let group = ((buffer >> bits) & 63) as u8;
            if offset != 0 && index == 0 && edges.left.is_none() {
                edges.left = Some((63 >> offset, group));
            } else {
                encoded.push(char::from(alphabet[usize::from(group)]));
            }
        }
    }
    if bits != 0 {
        let shift = 6 - bits;
        let group = ((buffer << shift) & 63) as u8;
        edges.right = Some(((63 << shift) & 63, group));
        if offset == 0 {
            let mut standalone = encoded.clone();
            standalone.push(char::from(alphabet[usize::from(group)]));
            while !standalone.len().is_multiple_of(4) {
                standalone.push('=');
            }
            add(standalone, Edges::default());
        }
    }
    if encoded.is_empty() {
        // A single byte straddling two sextets has no complete sextet.
        // Its eight constrained bits leave just sixteen possible pairs.
        if let (Some((mask, left)), Some((suffix, right))) = (edges.left, edges.right) {
            for first in 0u8..64 {
                if first & mask != left {
                    continue;
                }
                for last in 0u8..64 {
                    if last & suffix == right {
                        let pair = [alphabet[usize::from(first)], alphabet[usize::from(last)]];
                        add(pair.into_iter().map(char::from).collect(), Edges::default());
                    }
                }
            }
        }
    } else {
        add(encoded, edges);
    }
}
