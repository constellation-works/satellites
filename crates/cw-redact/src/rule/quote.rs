//! Whether the quote that ends one value also opens the next.

use std::ops::Range;

const SEPARATORS: [char; 11] = [',', ';', ')', '}', ']', '&', '|', '<', '>', '"', '\''];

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

    // Whether `outer` really ends at its closing quote: the other quotes on
    // the line pair up, however a backslash before one is read. With a stray
    // quote, the closing quote can be the one that opens `inner`.
    pub(super) fn close(&self, text: &str, outer: &Range<usize>, inner: &Range<usize>) -> bool {
        let (open, close) = (outer.start - 1, outer.end);
        let line = self.breaks.partition_point(|&at| at < open);
        let from = line.checked_sub(1).map_or(0, |index| self.breaks[index]);
        let to = self.breaks.get(line).map_or(text.len(), |&at| at);
        let style = |at: usize| text.as_bytes()[at] == b'"';
        self.paired(style(open), outer.clone())
            && [style(open), style(inner.start - 1)]
                .into_iter()
                .all(|double| self.paired(double, from..open) && self.paired(double, close + 1..to))
    }

    fn paired(&self, double: bool, span: Range<usize>) -> bool {
        let quotes = if double { &self.double } else { &self.single };
        let first = quotes.partition_point(|quote| quote.at < span.start);
        let last = quotes.partition_point(|quote| quote.at < span.end);
        let escaped = count(&quotes[..last]) - count(&quotes[..first]);
        (last - first).is_multiple_of(2) && escaped.is_multiple_of(2)
    }
}

fn push(quotes: &mut Vec<Quote>, at: usize, escaped: bool) {
    let escaped = count(quotes) + usize::from(escaped);
    quotes.push(Quote { at, escaped });
}

fn count(quotes: &[Quote]) -> usize {
    quotes.last().map_or(0, |quote| quote.escaped)
}

// Whether `inner` opens inside `outer`, or at its closing quote, and goes on
// past that quote.
pub(super) fn passes(outer: &Range<usize>, inner: &Range<usize>) -> bool {
    (outer.start..=outer.end + 1).contains(&inner.start) && inner.end > outer.end
}

// Whether `outer` ends where `inner` opens, and `inner` took only the text after
// the closing quote. Text attached to that quote, even through a separator, can
// still be a value.
pub(super) fn follows(text: &str, outer: &Range<usize>, inner: &Range<usize>) -> bool {
    let tail = text[outer.end + 1..inner.end].trim_start_matches(SEPARATORS);
    inner.start >= outer.end && (tail.is_empty() || tail.starts_with([' ', '\t']))
}
