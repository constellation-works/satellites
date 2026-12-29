//! Incremental matching with a transactional boundary at each input chunk.

mod line;

use aho_corasick::automaton::StateID;
use std::ops::Range;

use crate::value::PercentState;
use crate::{Error, Redactor};

/// A UTF-8 redaction stream. Concatenate the results of each successful call,
/// including the final call to [Self::finish]. Do not persist the raw chunks.
pub struct Stream<'a> {
    redactor: &'a Redactor,
    state: StateID,
    percent: PercentState,
    pending: String,
    runs: Vec<Run<'a>>,
    line: line::Line,
}

impl<'a> Stream<'a> {
    pub(crate) fn new(redactor: &'a Redactor) -> Self {
        Self {
            redactor,
            state: redactor.matcher.start,
            percent: PercentState::default(),
            pending: String::new(),
            runs: Vec::new(),
            line: line::Line::default(),
        }
    }

    /// Accept one chunk, returning completed lines. On [Error::PendingLimit]
    /// nothing is consumed or emitted. A different chunk may be retried.
    pub fn push(&mut self, chunk: &str) -> Result<String, Error> {
        let matcher = &self.redactor.matcher;
        let start = self.pending.len();
        self.pending.push_str(chunk);
        let bytes = self.pending.as_bytes();
        let mut state = self.state;
        let rollback = self
            .percent
            .checkpoint(chunk.len(), matcher.percent.window());
        let mut runs = self.runs.clone();
        for offset in start..bytes.len() {
            let mut record = |span, name| Run::insert(&mut runs, span, name);
            matcher.live_at(state, bytes, offset, true, &mut record);
            state = matcher.advance(state, bytes[offset]);
            matcher.live_at(state, bytes, offset + 1, false, &mut record);
            matcher
                .percent
                .step(&mut self.percent, bytes, offset, record);
        }

        let safe = matcher.safe(&self.pending, &self.percent);
        let count = runs.partition_point(|run| run.span.end <= safe);
        let cut = runs.get(count).map_or(safe, |run| safe.min(run.span.start));
        let limit = self.redactor.max_pending;
        if bytes.len() - cut > limit {
            rollback(&mut self.percent);
            self.pending.truncate(start);
            if self.pending.capacity() > limit.saturating_mul(2) {
                self.pending.shrink_to_fit();
            }
            return Err(Error::PendingLimit { limit });
        }

        self.state = state;
        self.runs = runs;
        Ok(self.release(count, cut))
    }

    /// Render the unfinished line except for a pending live value or PEM
    /// block. A shape split by a flush can go undetected.
    pub fn flush(&mut self) -> Result<String, Error> {
        Ok(self.line.flush(self.redactor))
    }

    fn release(&mut self, count: usize, cut: usize) -> String {
        let mut out = String::new();
        self.percent.release(
            cut,
            self.pending.len(),
            self.redactor.matcher.percent.window(),
        );
        if cut == 0 {
            return out;
        }
        let mut start = 0;
        for run in self.runs.drain(..count) {
            self.line.append(
                self.redactor,
                &self.pending[start..run.span.start],
                None,
                &mut out,
            );
            start = run.span.end;
            self.line.append(
                self.redactor,
                &self.pending[run.span],
                Some(run.name),
                &mut out,
            );
        }
        self.line
            .append(self.redactor, &self.pending[start..cut], None, &mut out);
        // State IDs survive commits. Offsets are relative to the retained bytes.
        self.pending.drain(..cut);
        for run in &mut self.runs {
            run.span.start -= cut;
            run.span.end -= cut;
        }
        out
    }

    /// Consume the stream and mask everything left, including an unclosed PEM.
    pub fn finish(mut self) -> Result<String, Error> {
        let mut out = self.release(self.runs.len(), self.pending.len());
        self.line.render(self.redactor, &mut out);
        Ok(out)
    }
}

// All arrivals end at the current byte, so only a suffix can overlap.
// Keep the winning match length separate from the growing union.
#[derive(Clone)]
struct Run<'a> {
    width: usize,
    span: Range<usize>,
    name: &'a str,
}

impl<'a> Run<'a> {
    fn insert(runs: &mut Vec<Self>, span: Range<usize>, name: &'a str) {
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
            current.span.start = prev.span.start.min(current.span.start);
        }
        runs.push(current);
    }

    fn rank(&self) -> (usize, std::cmp::Reverse<usize>, &str) {
        (self.span.start, std::cmp::Reverse(self.width), self.name)
    }
}
