//! Compile the ambiguity of literal percent signs and hex digits once.
//! The scanner never walks a list of possible starts.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use super::{PercentMatcher, Position, Row, escape};
use crate::Error;

// Bound determinization even for dictionaries with many ambiguous spellings.
// Count transition slots and the extra prefixes kept during construction.
const MAX_SLOTS: usize = 4 * 1024 * 1024;

// Charge for the trie and per-row metadata even with a tiny alphabet.
const MIN_ROW: usize = 32;

#[derive(Default)]
struct Node {
    edges: BTreeMap<u8, usize>,
    depth: usize,
    fail: usize,
    name: Option<usize>,
    output: Option<(Position, usize)>,
    pending: Position,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
struct Symbol {
    byte: u8,
    literal: Option<[u8; 2]>,
    suffix: [usize; 2],
}

// The failure chain of main represents all suffixes of decoded tokens.
// Only a literal escape or a start inside an escape needs its own position.
#[derive(Clone, Default, Eq, Ord, PartialEq, PartialOrd)]
struct State {
    main: usize,
    extra: BTreeMap<usize, Position>,
}

impl State {
    fn advance(&self, nodes: &[Node], main: usize, symbol: Symbol) -> Self {
        let mut next = Self {
            main,
            ..Self::default()
        };
        for (&node, &pos) in &self.extra {
            let start = Position::new(pos.back + 1, pos.skip.0);
            if let Some(&child) = nodes[node].edges.get(&symbol.byte) {
                next.add(nodes, child, start);
            }
            if let Some([hi, lo]) = symbol.literal
                && let Some(child) = path(nodes, node, &[b'%', hi, lo])
            {
                next.add(nodes, child, start);
            }
        }
        if let Some([hi, lo]) = symbol.literal {
            let mut node = self.main;
            loop {
                if let Some(child) = path(nodes, node, &[b'%', hi, lo]) {
                    next.add(nodes, child, Position::new(nodes[node].depth + 1, 0));
                }
                if node == 0 {
                    break;
                }
                node = nodes[node].fail;
            }
        }
        for (idx, node) in symbol.suffix.into_iter().enumerate() {
            if node != 0 {
                next.add(nodes, node, Position::new(1, idx + 1));
            }
        }
        next
    }

    fn row(&self, nodes: &[Node], names: &[String], width: usize) -> Row {
        let mut row = Row {
            next: vec![0; width],
            pending: nodes[self.main].pending,
            output: nodes[self.main].output,
        };
        for (&node, &pos) in &self.extra {
            if !nodes[node].edges.is_empty() {
                row.pending = row.pending.max(pos);
            }
            if let Some(name) = nodes[node].name
                && row
                    .output
                    .is_none_or(|(best, id)| pos > best || (pos == best && names[name] < names[id]))
            {
                row.output = Some((pos, name));
            }
        }
        row
    }

    fn add(&mut self, nodes: &[Node], node: usize, start: Position) {
        // For the same remaining pattern, the earlier start covers every
        // later match and wins its label. Avoid duplicating a decoded suffix.
        let mut suffix = self.main;
        while nodes[suffix].depth > nodes[node].depth {
            suffix = nodes[suffix].fail;
        }
        if suffix == node && Position::new(nodes[node].depth, 0) >= start {
            return;
        }
        let slot = self.extra.entry(node).or_default();
        *slot = start.max(*slot);
    }
}

pub(super) fn compile(raw: &BTreeMap<String, String>) -> Result<PercentMatcher, Error> {
    let mut matcher = PercentMatcher {
        decoded: super::decoded::Decoded::new(raw)?,
        rows: Vec::new(),
        plain: [0; 256],
        encoded: Box::new([None; 1024]),
        nibbles: 0,
        names: raw.values().cloned().collect(),
        longest: 0,
    };
    let mut nodes = vec![Node::default()];
    let mut literals = BTreeSet::new();
    let mut alphabet = BTreeSet::new();
    for (name, value) in raw.keys().enumerate() {
        matcher.longest = matcher
            .longest
            .max(value.len().checked_mul(3).ok_or(Error::Matcher)?);
        for byte in value.bytes() {
            matcher.nibbles |= 1 << (byte >> 4);
        }
        if !value.contains('%') {
            continue;
        }
        let mut node = 0;
        for byte in value.bytes() {
            alphabet.insert(byte);
            let index = nodes.len();
            let next = *nodes[node].edges.entry(byte).or_insert(index);
            if next == index {
                if index >= MAX_SLOTS / MIN_ROW {
                    return Err(Error::Matcher);
                }
                nodes.push(Node {
                    depth: nodes[node].depth + 1,
                    ..Node::default()
                });
            }
            node = next;
        }
        nodes[node].name = Some(name);
        for triple in value.as_bytes().windows(3) {
            if let [b'%', hi, lo] = *triple {
                literals.insert([hi, lo]);
            }
        }
    }

    let mut symbols = BTreeMap::new();
    for byte in alphabet {
        let symbol = Symbol {
            byte,
            literal: None,
            suffix: [0; 2],
        };
        matcher.plain[usize::from(byte)] = intern(&mut symbols, symbol);
    }
    // Keep both hex cases for literal suffixes. Column zero resets the trie.
    const HEX: &[u8] = b"0123456789abcdefABCDEF";
    for &hi in HEX {
        for &lo in HEX {
            let Some(index) = escape(hi, lo) else {
                continue;
            };
            let byte = index.to_le_bytes()[0];
            if matcher.nibbles & (1 << (byte >> 4)) == 0 {
                continue;
            }
            let symbol = Symbol {
                byte,
                literal: literals.contains(&[hi, lo]).then_some([hi, lo]),
                suffix: [
                    path(&nodes, 0, &[hi, lo]).unwrap_or(0),
                    path(&nodes, 0, &[lo]).unwrap_or(0),
                ],
            };
            let column = if matcher.plain[usize::from(byte)] == 0
                && symbol.literal.is_none()
                && symbol.suffix == [0; 2]
            {
                0
            } else {
                intern(&mut symbols, symbol)
            };
            matcher.encoded[index] = Some(column);
        }
    }
    let width = symbols.len() + 1;
    let cost = width.max(MIN_ROW);
    if nodes.len() > MAX_SLOTS / cost {
        return Err(Error::Matcher);
    }
    let goto = failures(&mut nodes, &matcher.plain, width);
    let mut states = BTreeMap::from([(State::default(), 0)]);
    let mut queue = VecDeque::from([State::default()]);
    let mut budget = MAX_SLOTS - cost;
    while let Some(state) = queue.pop_front() {
        let mut row = state.row(&nodes, &matcher.names, width);
        for (&symbol, &column) in &symbols {
            let next = goto[state.main][matcher.plain[usize::from(symbol.byte)]];
            let target = state.advance(&nodes, next, symbol);
            let index = states.len();
            let slot = states.entry(target);
            row.next[column] = match slot {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    budget = budget
                        .checked_sub(cost + 8 * entry.key().extra.len())
                        .ok_or(Error::Matcher)?;
                    queue.push_back(entry.key().clone());
                    entry.insert(index);
                    index
                }
            };
        }
        matcher.rows.push(row);
    }
    Ok(matcher)
}

fn intern(symbols: &mut BTreeMap<Symbol, usize>, symbol: Symbol) -> usize {
    let column = symbols.len() + 1;
    *symbols.entry(symbol).or_insert(column)
}

fn path(nodes: &[Node], mut from: usize, bytes: &[u8]) -> Option<usize> {
    for byte in bytes {
        from = *nodes[from].edges.get(byte)?;
    }
    Some(from)
}

// Breadth-first order lets each row inherit the already completed suffix row.
fn failures(nodes: &mut [Node], plain: &[usize; 256], width: usize) -> Vec<Vec<usize>> {
    let mut goto = vec![Vec::new(); nodes.len()];
    let mut queue = VecDeque::from([0]);
    while let Some(idx) = queue.pop_front() {
        let fail = nodes[idx].fail;
        let pos = Position::new(nodes[idx].depth, 0);
        nodes[idx].pending = if nodes[idx].edges.is_empty() {
            nodes[fail].pending
        } else {
            pos
        };
        nodes[idx].output = nodes[idx]
            .name
            .map(|name| (pos, name))
            .or(nodes[fail].output);
        let mut row = if idx == 0 {
            vec![0; width]
        } else {
            goto[fail].clone()
        };
        for (&byte, &child) in &nodes[idx].edges {
            let column = plain[usize::from(byte)];
            nodes[child].fail = row[column];
            row[column] = child;
            queue.push_back(child);
        }
        goto[idx] = row;
    }
    goto
}
