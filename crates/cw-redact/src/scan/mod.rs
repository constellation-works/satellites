//! Original byte offsets, including all overlapping live-value matches.

use aho_corasick::automaton::{Automaton, StateID};
use aho_corasick::nfa::contiguous::NFA;
use aho_corasick::{Anchored, MatchKind};
use std::collections::BTreeMap;
use std::ops::Range;

use crate::Error;
use crate::rule::Rules;
use crate::value::{Edges, PercentMatcher, PercentState, Values};

/// One contiguous union of overlapping matches in the original UTF-8 input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// Half-open byte offsets in the original text.
    pub span: Range<usize>,
    /// The selected live-value name or rule identifier.
    pub id: String,
    /// The name supplied to the marker callback.
    pub label: String,
    /// True when a live registration takes precedence over any shape.
    pub live: bool,
}

#[derive(Default)]
struct Roles {
    live: BTreeMap<Edges, String>,
    rules: Vec<usize>,
}

pub(crate) struct Matcher {
    pub(crate) values: Values,
    index: NFA,
    pub(crate) start: StateID,
    percent: PercentMatcher,
    prefixes: [usize; 256],
    roles: Vec<Roles>,
    unconditional: Vec<bool>,
    longest: usize,
}

impl Matcher {
    pub(crate) fn new(values: Values, rules: &Rules) -> Result<Self, Error> {
        let percent = PercentMatcher::new(&values.raw);
        let mut by_pattern = BTreeMap::<&str, Roles>::new();
        let mut longest = percent.longest();
        let mut prefixes = [0; 256];
        for (form, live) in &values.forms {
            for edges in live.keys() {
                edges.prefixes(form.as_bytes(), &mut prefixes);
                longest = longest.max(edges.span_len(form.len()));
            }
            by_pattern.entry(form).or_default().live.clone_from(live);
        }
        let mut unconditional = Vec::new();
        for (index, keywords) in rules.keywords().enumerate() {
            unconditional.push(keywords.is_empty());
            for keyword in keywords {
                by_pattern.entry(keyword).or_default().rules.push(index);
            }
        }
        let index = NFA::builder()
            .prefilter(false)
            .match_kind(MatchKind::Standard)
            .build(by_pattern.keys())
            .map_err(|_| Error::Matcher)?;
        let start = index
            .start_state(Anchored::No)
            .map_err(|_| Error::Matcher)?;
        let roles = by_pattern.into_values().collect();
        Ok(Self {
            values,
            index,
            start,
            percent,
            prefixes,
            roles,
            unconditional,
            longest,
        })
    }

    pub(crate) fn longest(&self) -> usize {
        self.longest
    }

    // Any future live span starts at a character boundary. Round up to
    // the first possible start when the bound falls inside a scalar.
    pub(crate) fn safe(&self, text: &str, percent: &PercentState) -> usize {
        let width = text
            .as_bytes()
            .last()
            .map_or(0, |&byte| self.prefixes[usize::from(byte)]);
        let mut offset = text
            .len()
            .saturating_sub(width)
            .min(self.percent.safe(percent, text.as_bytes()));
        while !text.is_char_boundary(offset) {
            offset += 1;
        }
        offset
    }

    pub(crate) fn release_percent(
        &self,
        percent: &mut PercentState,
        len: usize,
        cut: usize,
        bytes: &[u8],
    ) {
        self.percent.release(percent, len, cut, bytes);
    }

    pub(crate) fn step_percent<'a>(
        &'a self,
        percent: &mut PercentState,
        bytes: &[u8],
        offset: usize,
        visit: impl FnMut(Range<usize>, &'a str),
    ) {
        self.percent.step(percent, bytes, offset, visit);
    }

    pub(crate) fn advance(&self, state: StateID, byte: u8) -> StateID {
        self.index.next_state(Anchored::No, state, byte)
    }

    // A trailing mixed sextet can be checked only on the following byte.
    // The previous state is still available even at the start of a new chunk.
    pub(crate) fn live_at<'a>(
        &'a self,
        state: StateID,
        input: &[u8],
        end: usize,
        delayed: bool,
        mut visit: impl FnMut(Range<usize>, &'a str),
    ) {
        for (length, roles) in self.matches(state) {
            let Some(start) = end.checked_sub(length) else {
                continue;
            };
            for (&edges, name) in &roles.live {
                if edges.needs_right() == delayed
                    && let Some(span) = edges.span(input, start..end)
                {
                    visit(span, name);
                }
            }
        }
    }

    pub(crate) fn active(&self, text: &str) -> Vec<bool> {
        let mut active = self.unconditional.clone();
        let mut state = self.start;
        for byte in text.bytes() {
            state = self.advance(state, byte);
            for (_, roles) in self.matches(state) {
                for &index in &roles.rules {
                    active[index] = true;
                }
            }
        }
        active
    }

    pub(crate) fn find(&self, text: &str) -> (Vec<Finding>, Vec<bool>) {
        let mut active = self.unconditional.clone();
        let mut found = Vec::new();
        let mut state = self.start;
        let mut percent = PercentState::default();
        let bytes = text.as_bytes();
        for (offset, &byte) in bytes.iter().enumerate() {
            state = self.advance(state, byte);
            for (length, roles) in self.matches(state) {
                for &index in &roles.rules {
                    active[index] = true;
                }
                let end = offset + 1;
                for (&edges, name) in &roles.live {
                    if let Some(span) = edges.span(bytes, end - length..end) {
                        found.push(Finding {
                            span,
                            id: name.clone(),
                            label: name.clone(),
                            live: true,
                        });
                    }
                }
            }
            self.percent
                .step(&mut percent, bytes, offset, |span, name| {
                    found.push(Finding {
                        span,
                        id: name.to_owned(),
                        label: name.to_owned(),
                        live: true,
                    });
                });
        }
        (merge(found), active)
    }

    fn matches(&self, state: StateID) -> impl Iterator<Item = (usize, &Roles)> {
        let count = if self.index.is_match(state) {
            self.index.match_len(state)
        } else {
            0
        };
        (0..count).map(move |index| {
            let id = self.index.match_pattern(state, index);
            (self.index.pattern_len(id), &self.roles[id.as_usize()])
        })
    }
}

pub(crate) fn merge(mut hits: Vec<Finding>) -> Vec<Finding> {
    hits.sort_unstable_by_key(|hit| hit.span.start);
    let mut result = Vec::new();
    let mut iter = hits.into_iter().peekable();
    while let Some(mut winner) = iter.next() {
        let mut union = winner.span.clone();
        while let Some(hit) = iter.next_if(|next| next.span.start < union.end) {
            union.end = union.end.max(hit.span.end);
            if priority(&hit) < priority(&winner) {
                winner = hit;
            }
        }
        winner.span = union;
        result.push(winner);
    }
    result
}

fn priority(hit: &Finding) -> (bool, usize, std::cmp::Reverse<usize>, &str) {
    (
        !hit.live,
        hit.span.start,
        std::cmp::Reverse(hit.span.len()),
        &hit.id,
    )
}
