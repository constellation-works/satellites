//! One borrowed winner per disjoint live-value run.

use std::ops::Range;

#[derive(Clone)]
pub(crate) struct Run<'a> {
    width: usize,
    pub(crate) span: Range<usize>,
    pub(crate) name: &'a str,
}

impl<'a> Run<'a> {
    // Every arrival covers the current byte. Earlier runs start no later
    // than that byte, so only a suffix can overlap. In a one-shot scan a
    // decoded token or a shared base64 symbol can end ahead of the cursor.
    pub(crate) fn insert(runs: &mut Vec<Self>, span: Range<usize>, name: &'a str) {
        let mut current = Self {
            width: span.len(),
            span,
            name,
        };
        while let Some(prev) = runs.pop_if(|last| last.span.end > current.span.start) {
            if prev.rank() < current.rank() {
                current.name = prev.name;
                current.width = prev.width;
            }
            current.span.end = prev.span.end.max(current.span.end);
            current.span.start = prev.span.start.min(current.span.start);
        }
        runs.push(current);
    }

    // The winner always starts at the union's left edge. Rank by its
    // original width, even after later matches have extended the union.
    fn rank(&self) -> (usize, std::cmp::Reverse<usize>, &str) {
        (self.span.start, std::cmp::Reverse(self.width), self.name)
    }
}
