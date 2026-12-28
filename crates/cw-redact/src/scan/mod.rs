//! Original byte offsets, including all overlapping live-value matches.

use aho_corasick::{AhoCorasick, MatchKind};
use std::collections::BTreeMap;
use std::ops::Range;

use crate::Error;
use crate::rule::Rules;
use crate::value::{Edges, Values};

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
    index: AhoCorasick,
    roles: Vec<Roles>,
    unconditional: Vec<bool>,
    longest: usize,
}

impl Matcher {
    pub(crate) fn new(values: Values, rules: &Rules) -> Result<Self, Error> {
        let mut by_pattern = BTreeMap::<&str, Roles>::new();
        let mut longest = 0;
        for (form, live) in &values.forms {
            for edges in live.keys() {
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
        let index = AhoCorasick::builder()
            .match_kind(MatchKind::Standard)
            .build(by_pattern.keys())
            .map_err(|_| Error::Matcher)?;
        let roles = by_pattern.into_values().collect();
        Ok(Self {
            values,
            index,
            roles,
            unconditional,
            longest,
        })
    }

    pub(crate) fn longest(&self) -> usize {
        self.longest
    }

    pub(crate) fn find(&self, text: &str) -> (Vec<Finding>, Vec<bool>) {
        let mut active = self.unconditional.clone();
        let mut found = Vec::new();
        for hit in self.index.find_overlapping_iter(text) {
            let roles = &self.roles[hit.pattern().as_usize()];
            for &index in &roles.rules {
                active[index] = true;
            }
            for (&edges, name) in &roles.live {
                if let Some(span) = edges.span(text.as_bytes(), hit.range()) {
                    found.push(Finding {
                        span,
                        id: name.clone(),
                        label: name.clone(),
                        live: true,
                    });
                }
            }
        }
        (merge(found), active)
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
