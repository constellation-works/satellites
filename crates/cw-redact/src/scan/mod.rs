//! Original byte offsets, including all overlapping live-value matches.

mod percent;
mod run;

use aho_corasick::automaton::{Automaton, StateID};
use aho_corasick::nfa::contiguous::NFA;
use aho_corasick::{Anchored, MatchKind};
use std::collections::BTreeMap;
use std::ops::Range;

use crate::Error;
use crate::rule::Rules;
use crate::value::{Edges, Values};
use percent::Percent;

pub(crate) use percent::{PercentState, Token};
pub(crate) use run::Run;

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
    percent: percent::Spellings,
}

pub(crate) struct Matcher {
    pub(crate) values: Values,
    index: NFA,
    pub(crate) start: StateID,
    pub(crate) percent: Percent,
    prefixes: [usize; 256],
    roles: Vec<Roles>,
    unconditional: Vec<bool>,
    longest: usize,
}

impl Matcher {
    pub(crate) fn new(values: Values, rules: &Rules) -> Result<Self, Error> {
        let mut by_pattern = BTreeMap::<&str, Roles>::new();
        let percent = Percent::new(&values.raw, &mut by_pattern)?;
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
    pub(crate) fn safe(&self, text: &str, percent: &PercentState, waiting: usize) -> usize {
        // A pending percent sign cannot continue a literal or base64 form
        // unless a registered value itself contains a percent sign.
        let width = if waiting != 0 && !self.percent.literal {
            0
        } else {
            text.as_bytes()
                .last()
                .map_or(0, |&byte| self.prefixes[usize::from(byte)])
        };
        let mut offset = text
            .len()
            .saturating_sub(width)
            .min(percent.safe(text.len()));
        while !text.is_char_boundary(offset) {
            offset += 1;
        }
        offset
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
        if self.longest > 0 && text.as_bytes().contains(&b'%') {
            self.collect::<true>(text)
        } else {
            self.collect::<false>(text)
        }
    }

    fn collect<const ESCAPES: bool>(&self, text: &str) -> (Vec<Finding>, Vec<bool>) {
        let mut active = self.unconditional.clone();
        let mut found = Vec::new();
        let mut state = self.start;
        let bytes = text.as_bytes();
        let mut lane = PercentState::default();
        let mut next = 0;
        for (offset, &byte) in bytes.iter().enumerate() {
            if ESCAPES && offset == next {
                let token = Token::at(bytes, offset);
                next = token.end;
                lane.step(self, state, bytes, token, |span, name| {
                    Run::insert(&mut found, span, name);
                });
            }
            #[cfg(test)]
            percent::count(0);
            state = self.advance(state, byte);
            for (length, roles) in self.matches(state) {
                #[cfg(test)]
                percent::count(3);
                for &index in &roles.rules {
                    active[index] = true;
                }
                let end = offset + 1;
                for (&edges, name) in &roles.live {
                    if let Some(span) = edges.span(bytes, end - length..end) {
                        Run::insert(&mut found, span, name);
                    }
                }
            }
            #[cfg(test)]
            PEAK_RETAINED.set(PEAK_RETAINED.get().max(found.len()));
        }
        let live = found
            .into_iter()
            .map(|run| Finding {
                span: run.span,
                id: run.name.to_owned(),
                label: run.name.to_owned(),
                live: true,
            })
            .collect();
        (live, active)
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

#[cfg(test)]
thread_local! {
    static PEAK_RETAINED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[test]
fn retained_live_findings_follow_disjoint_runs() {
    let filter = crate::Redactor::builder()
        .value("pair", "gg")
        .value("triple", "ggg")
        .build()
        .unwrap();
    for unit in ["g", "%67"] {
        for length in [16, 512] {
            let block = unit.repeat(length);
            let input = format!("{block}!{block}");
            PEAK_RETAINED.set(0);
            assert_eq!(filter.scan(&input).len(), 2);
            assert_eq!(PEAK_RETAINED.get(), 2);
        }
    }
}
