//! Line boundaries apply only to finalized bytes, never inside a live union.

use std::ops::Range;

use crate::{Finding, Redactor};

const LINE_LIMIT: usize = 8192;

// The rendered segment that a moved token came from. It is matched again as
// left context, so a rule that covers the token still does after the move.
#[derive(Default)]
struct Before {
    input: String,
    live: Vec<Finding>,
}

#[derive(Default)]
pub(super) struct Line {
    input: String,
    live: Vec<Finding>,
    before: Before,
    pem: Pem,
    left_identifier: bool,
    waiting: bool,
    // The last rendered segment ended inside a line.
    partial: bool,
    finished: bool,
}

impl Line {
    fn candidates(&self, filter: &Redactor) -> Vec<Finding> {
        let mut hits = if self.before.input.is_empty() {
            let active = filter.matcher.active(&self.input);
            filter.candidates(&self.input, &self.live, &active, &self.whole())
        } else {
            self.in_context(filter)
        };
        if self.left_identifier {
            hits.retain(|hit| hit.span.start != 0 || !filter.rules.token(hit));
        }
        hits
    }

    // The segment is one line, so it is complete or empty of complete lines.
    fn whole(&self) -> Range<usize> {
        let complete = !self.partial && (self.finished || self.input.ends_with('\n'));
        0..if complete { self.input.len() } else { 0 }
    }

    fn in_context(&self, filter: &Redactor) -> Vec<Finding> {
        let cut = self.before.input.len();
        let text = format!("{}{}", self.before.input, self.input);
        let mut live = self.before.live.clone();
        live.extend(self.live.iter().cloned().map(|mut hit| {
            hit.span.start += cut;
            hit.span.end += cut;
            hit
        }));
        let active = filter.matcher.active(&text);
        let mut hits = filter.candidates(&text, &live, &active, &(0..0));
        hits.retain(|hit| hit.span.end > cut);
        for hit in &mut hits {
            hit.span.start = hit.span.start.saturating_sub(cut);
            hit.span.end -= cut;
        }
        hits
    }

    fn trailing(&self, filter: &Redactor, hit: &Finding) -> bool {
        hit.span.end == self.input.len() && filter.rules.token(hit)
    }

    fn continues(&self, filter: &Redactor, ch: char) -> bool {
        self.candidates(filter).iter().any(|hit| {
            self.trailing(filter, hit)
                && filter
                    .rules
                    .continues(hit, &self.input[hit.span.clone()], ch)
        })
    }

    pub(super) fn append(
        &mut self,
        filter: &Redactor,
        text: &str,
        name: Option<&str>,
        out: &mut String,
    ) {
        if let Some(label) = name {
            if self.waiting
                && let Some(ch) = text.chars().next()
            {
                self.neighbor(filter, out, ch, true);
            }
            let start = self.input.len();
            self.live.push(Finding {
                span: start..start + text.len(),
                id: label.to_owned(),
                label: label.to_owned(),
                live: true,
            });
        }
        for (index, ch) in text.char_indices() {
            if self.waiting {
                self.neighbor(filter, out, ch, false);
            }
            self.input.push(ch);
            self.pem.step(&self.input, ch);
            if name.is_some() && index + ch.len_utf8() < text.len() {
                continue;
            }
            if ch == '\n' || self.input.len() >= LINE_LIMIT {
                self.waiting = false;
                self.boundary(filter, out);
            }
        }
    }

    pub(super) fn flush(&mut self, filter: &Redactor) -> String {
        let mut out = String::new();
        self.boundary(filter, &mut out);
        out
    }

    pub(super) fn finish(&mut self, filter: &Redactor, out: &mut String) {
        self.finished = true;
        self.segment(filter, out, Some(false));
    }

    // The first finalized scalar after a possible token supplies the
    // missing boundary. A live span is indivisible and acts as a delimiter.
    fn neighbor(&mut self, filter: &Redactor, out: &mut String, ch: char, live: bool) {
        let joined = !live && filter.rules.identifier(ch);
        if self.input.len() < LINE_LIMIT {
            self.waiting = joined;
            return;
        }
        self.waiting = false;
        // A partial header at the cap must survive if this scalar extends it.
        if let Some(cut) = self.pem.partial_start(&self.input)
            && (Pem::BEGIN[self.input.len() - cut..].starts_with(ch)
                || (ch == '-' && self.input.ends_with('-')))
        {
            self.split(filter, out, cut, None, true);
            return;
        }
        // A provider's alphabet can be wider than the identifier class, so
        // ask the token's own rule as well.
        let continues = !live && self.continues(filter, ch);
        if joined || continues {
            // Only a scalar outside the token can suppress it. A token that
            // fills the line and still continues keeps this part masked.
            self.split(filter, out, self.input.len(), None, !continues);
        } else {
            self.segment(filter, out, Some(false));
        }
    }

    // Check token edges before merging. Dropping a merged token could
    // discard a live or context finding that overlaps it.
    fn segment(&mut self, filter: &Redactor, out: &mut String, right_identifier: Option<bool>) {
        if self.input.is_empty() {
            return;
        }
        let ends_live = self
            .live
            .last()
            .is_some_and(|hit| hit.span.end == self.input.len());
        let mut hits = self.candidates(filter);
        let at_end = |hit: &Finding| self.trailing(filter, hit);
        match right_identifier {
            None if hits.iter().any(at_end) => {
                // A following identifier byte can itself extend the token.
                // Keep it on this line while there is space. Repeated flushes
                // need no rescan until the identifier ends.
                self.waiting = true;
                return;
            }
            Some(true) => hits.retain(|hit| !at_end(hit)),
            _ => {}
        }
        self.waiting = false;
        self.left_identifier = !ends_live
            && self
                .input
                .chars()
                .next_back()
                .is_some_and(|ch| filter.rules.identifier(ch));
        hits.append(&mut self.live);
        filter.render(&self.input, crate::scan::merge(hits), out);
        self.partial = !self.input.ends_with('\n');
        self.input.clear();
        self.before = Before::default();
        self.pem = Pem::default();
    }

    // Leave a possible header prefix for the next chunk, even if it
    // straddles the line cap. A run touching that prefix stays intact.
    fn boundary(&mut self, filter: &Redactor, out: &mut String) {
        if self.pem.inside || self.waiting {
            return;
        }
        let candidate = self.pem.candidate(&self.input);
        let Some(cut) = candidate.or_else(|| self.pem.partial_start(&self.input)) else {
            self.segment(filter, out, None);
            return;
        };
        // The partial header can itself be the tail of a complete token.
        // Preserve both readings until a neighbor or EOF settles the cut.
        if candidate.is_none()
            && cut > 0
            && self
                .candidates(filter)
                .iter()
                .any(|hit| self.trailing(filter, hit))
        {
            self.waiting = true;
            return;
        }
        self.split(filter, out, cut, candidate, true);
    }

    fn split(
        &mut self,
        filter: &Redactor,
        out: &mut String,
        mut cut: usize,
        candidate: Option<usize>,
        right_identifier: bool,
    ) {
        // A token can extend into the header prefix, and a live run can
        // overlap that token. Merging first finds the whole connected span
        // without repeatedly moving the cut back through individual hits.
        let mut spans = self.candidates(filter);
        spans.retain(|hit| filter.rules.token(hit));
        spans.extend(self.live.iter().cloned());
        let end = self.input.len();
        let mut forced_split = false;
        let mut moved = false;
        if let Some(hit) = crate::scan::merge(spans).into_iter().find(|hit| {
            hit.span.start < cut && (hit.span.end > cut || cut == end && hit.span.end == end)
        }) {
            // A token filling the entire buffer cannot move to another
            // segment. The live union still takes precedence over the cap.
            if hit.span.start > 0 || end < LINE_LIMIT {
                cut = hit.span.start;
                moved = true;
            } else {
                // When a header prefix has to stay behind, its dashes are
                // inside the matched token. Keep masking the complete prefix.
                forced_split = true;
            }
        }
        if cut == end {
            self.segment(filter, out, Some(right_identifier));
            return;
        }
        let count = self.live.partition_point(|hit| hit.span.end <= cut);
        if let Some(hit) = self.live.get(count) {
            cut = cut.min(hit.span.start);
        }
        if cut == 0 {
            self.pem.delimiter = candidate;
            return;
        }
        let tail = self.input.split_off(cut);
        let mut later = self.live.split_off(count);
        let after_delimiter = self.pem.after_delimiter.saturating_sub(cut);
        let joined = !forced_split
            && later.first().is_none_or(|hit| hit.span.start != cut)
            && tail
                .chars()
                .next()
                .is_some_and(|ch| filter.rules.identifier(ch));
        let before = moved.then(|| Before {
            input: self.input.clone(),
            live: self.live.clone(),
        });
        self.segment(filter, out, Some(joined));
        for hit in &mut later {
            hit.span.start -= cut;
            hit.span.end -= cut;
        }
        self.pem.after_delimiter = after_delimiter;
        self.pem.delimiter = candidate.map(|start| start - cut);
        self.input = tail;
        self.live = later;
        self.before = before.unwrap_or_default();
    }
}

// Track delimiters in one pass even when the body spans thousands of lines.
// The private-key rule still owns capture and rendering, including at EOF.
#[derive(Default)]
struct Pem {
    inside: bool,
    delimiter: Option<usize>,
    // Neither delimiter can lend its final hyphens to the next one.
    after_delimiter: usize,
}

impl Pem {
    const BEGIN: &str = "-----BEGIN ";

    fn candidate(&self, input: &str) -> Option<usize> {
        let start = self.delimiter?;
        if input.len() - start < LINE_LIMIT {
            return Some(start);
        }
        // The label is ASCII. Keep the earliest later header that still fits,
        // even if a live match carried the line past the usual limit.
        let from = input.len() - (LINE_LIMIT - 1);
        input[from..].find(Self::BEGIN).map(|offset| from + offset)
    }

    fn partial_start(&self, input: &str) -> Option<usize> {
        let suffix = &input[self.after_delimiter..];
        (1..Self::BEGIN.len())
            .rev()
            .find(|&len| suffix.ends_with(&Self::BEGIN[..len]))
            .map(|len| input.len() - len)
    }

    fn step(&mut self, input: &str, ch: char) {
        if self.delimiter.is_some() {
            if input.ends_with("PRIVATE KEY-----") {
                self.after_delimiter = input.len();
                self.inside = !self.inside;
                self.delimiter = None;
            } else if !(ch.is_ascii_uppercase() || ch.is_ascii_digit() || matches!(ch, ' ' | '-')) {
                self.delimiter = None;
            }
        } else {
            let prefix = if self.inside {
                "-----END "
            } else {
                Self::BEGIN
            };
            if input[self.after_delimiter..].ends_with(prefix) {
                self.delimiter = Some(input.len() - prefix.len());
            }
        }
    }
}
