//! Line boundaries apply only to finalized bytes, never inside a live union.

use crate::{Finding, Redactor};

const LINE_LIMIT: usize = 8192;

#[derive(Default)]
pub(super) struct Line {
    input: String,
    live: Vec<Finding>,
    pem: Pem,
}

impl Line {
    pub(super) fn append(
        &mut self,
        filter: &Redactor,
        text: &str,
        name: Option<&str>,
        out: &mut String,
    ) {
        if let Some(label) = name {
            let start = self.input.len();
            self.live.push(Finding {
                span: start..start + text.len(),
                id: label.to_owned(),
                label: label.to_owned(),
                live: true,
            });
        }
        for (index, ch) in text.char_indices() {
            self.input.push(ch);
            self.pem.step(&self.input, ch);
            if name.is_some() && index + ch.len_utf8() < text.len() {
                continue;
            }
            if ch == '\n' || self.input.len() >= LINE_LIMIT {
                self.boundary(filter, out);
            }
        }
    }

    pub(super) fn flush(&mut self, filter: &Redactor) -> String {
        let mut out = String::new();
        self.boundary(filter, &mut out);
        out
    }

    pub(super) fn render(&mut self, filter: &Redactor, out: &mut String) {
        if self.input.is_empty() {
            return;
        }
        let active = filter.matcher.active(&self.input);
        let hits = filter.shapes(&self.input, std::mem::take(&mut self.live), &active);
        filter.render(&self.input, hits, out);
        self.input.clear();
        self.pem = Pem::default();
    }

    // Leave a possible header prefix for the next chunk, even if it
    // straddles the line cap. A run touching that prefix stays intact.
    fn boundary(&mut self, filter: &Redactor, out: &mut String) {
        if self.pem.inside {
            return;
        }
        let candidate = self.pem.candidate(&self.input);
        let Some(mut cut) = candidate.or_else(|| self.pem.partial_start(&self.input)) else {
            self.render(filter, out);
            return;
        };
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
        for hit in &mut later {
            hit.span.start -= cut;
            hit.span.end -= cut;
        }
        let after_footer = self.pem.after_footer.saturating_sub(cut);
        self.render(filter, out);
        self.pem.after_footer = after_footer;
        self.pem.delimiter = candidate.map(|start| start - cut);
        self.input = tail;
        self.live = later;
    }
}

// Track delimiters in one pass even when the body spans thousands of lines.
// The private-key rule still owns capture and rendering, including at EOF.
#[derive(Default)]
struct Pem {
    inside: bool,
    delimiter: Option<usize>,
    // Closing hyphens belong to their block, even with more text on the same line.
    after_footer: usize,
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
        let suffix = &input[self.after_footer..];
        (1..Self::BEGIN.len())
            .rev()
            .find(|&len| suffix.ends_with(&Self::BEGIN[..len]))
            .map(|len| input.len() - len)
    }

    fn step(&mut self, input: &str, ch: char) {
        if self.delimiter.is_some() {
            if input.ends_with("PRIVATE KEY-----") {
                if self.inside {
                    self.after_footer = input.len();
                }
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
            if input[self.after_footer..].ends_with(prefix) {
                self.delimiter = Some(input.len() - prefix.len());
            }
        }
    }
}
