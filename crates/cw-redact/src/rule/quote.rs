//! Whether the quote that ends one value also opens the next.

use std::ops::Range;

const SEPARATORS: [char; 11] = [',', ';', ')', '}', ']', '&', '|', '<', '>', '"', '\''];

pub(super) struct Value {
    pub(super) span: Range<usize>,
    // Whether the assignment starts after the one before it has ended. Its key
    // can otherwise be part of an earlier value, and its quote a closing one.
    pub(super) apart: bool,
}

impl Value {
    // Whether `inner` opens inside this value, or at its closing quote, and
    // goes on past that quote.
    pub(super) fn passed_by(&self, inner: &Self) -> bool {
        let (start, end) = (self.span.start, self.span.end);
        (start..=end + 1).contains(&inner.span.start) && inner.span.end > end
    }

    // Whether `inner` opens at the closing quote and took only the text after
    // it. Text attached to that quote, even through a separator, can still be
    // a value.
    pub(super) fn followed_by(&self, inner: &Self, text: &str) -> bool {
        let after = self.span.end + 1;
        let tail = text[after..inner.span.end].trim_start_matches(SEPARATORS);
        self.apart
            && inner.span.start == after
            && (tail.is_empty() || tail.starts_with([' ', '\t']))
    }
}

struct Quote {
    at: usize,
    // How many quotes of this style follow an odd number of backslashes, up
    // to and including this one.
    escaped: usize,
}

// Quotes and line endings by position, so that each check is a binary search.
pub(super) struct Quotes {
    breaks: Vec<usize>,
    single: Vec<Quote>,
    double: Vec<Quote>,
}

impl Quotes {
    pub(super) fn new(text: &str) -> Self {
        let mut quotes = Self {
            breaks: Vec::new(),
            single: Vec::new(),
            double: Vec::new(),
        };
        let mut escaped = false;
        for (at, byte) in text.bytes().enumerate() {
            match byte {
                b'\r' | b'\n' => quotes.breaks.push(at),
                b'\'' => push(&mut quotes.single, at, escaped),
                b'"' => push(&mut quotes.double, at, escaped),
                _ => {}
            }
            escaped = byte == b'\\' && !escaped;
        }
        quotes
    }

    // Whether `outer` really ends at its closing quote: the other quotes of its
    // style on the line pair up, however a backslash before one is read. With
    // a stray quote, the closing quote can be the one that opens a value.
    pub(super) fn close(&self, text: &str, outer: &Range<usize>) -> bool {
        let (open, close) = (outer.start - 1, outer.end);
        let line = self.breaks.partition_point(|&at| at < open);
        let from = line.checked_sub(1).map_or(0, |index| self.breaks[index]);
        let to = self.breaks.get(line).map_or(text.len(), |&at| at);
        let quotes = if text.as_bytes()[open] == b'"' {
            &self.double
        } else {
            &self.single
        };
        [from..open, outer.clone(), close + 1..to]
            .into_iter()
            .all(|part| paired(quotes, part))
    }
}

fn paired(quotes: &[Quote], part: Range<usize>) -> bool {
    let first = quotes.partition_point(|quote| quote.at < part.start);
    let last = quotes.partition_point(|quote| quote.at < part.end);
    let escaped = count(&quotes[..last]) - count(&quotes[..first]);
    (last - first).is_multiple_of(2) && escaped.is_multiple_of(2)
}

fn push(quotes: &mut Vec<Quote>, at: usize, escaped: bool) {
    let escaped = count(quotes) + usize::from(escaped);
    quotes.push(Quote { at, escaped });
}

fn count(quotes: &[Quote]) -> usize {
    quotes.last().map_or(0, |quote| quote.escaped)
}
