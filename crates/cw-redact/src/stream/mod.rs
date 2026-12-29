//! Incremental matching with a transactional boundary at each input chunk.

mod line;

use aho_corasick::automaton::StateID;
use std::ops::Range;

use crate::scan::{PercentState, Token};
use crate::{Error, Redactor};

/// A UTF-8 redaction stream. Concatenate the results of each successful call,
/// including the final call to [Self::finish]. Do not persist the raw chunks.
pub struct Stream<'a> {
    redactor: &'a Redactor,
    state: StateID,
    percent: PercentState,
    waiting: usize,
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
            waiting: 0,
            pending: String::new(),
            runs: Vec::new(),
            line: line::Line::default(),
        }
    }

    /// Accept one chunk, returning completed lines. On [Error::PendingLimit]
    /// nothing is consumed or emitted. A different chunk may be retried.
    pub fn push(&mut self, chunk: &str) -> Result<String, Error> {
        self.accept(chunk, false)
    }

    /// Render the unfinished line subject to live and PEM holdback. A
    /// trailing provider token can keep the segment buffered until its
    /// identifier boundary is known. A neighboring live match can act as
    /// a delimiter. Call [Self::finish] to resolve the final segment.
    ///
    /// A flush can split a shape or give a context rule a new line start
    /// or word boundary.
    /// For example, flushing after the `x` in `xBearer demo` makes the
    /// bearer rule mask `demo` in the next segment.
    pub fn flush(&mut self) -> Result<String, Error> {
        Ok(self.line.flush(self.redactor))
    }

    // Defer both scans at an incomplete escape. This keeps all arrivals
    // in end-offset order, even when a chunk ends after the first digit.
    fn accept(&mut self, chunk: &str, finishing: bool) -> Result<String, Error> {
        let matcher = &self.redactor.matcher;
        let start = self.pending.len();
        self.pending.push_str(chunk);
        let bytes = self.pending.as_bytes();
        let mut state = self.state;
        let mut offset = start - self.waiting;
        let waiting = if finishing {
            0
        } else {
            matcher.percent.waiting(bytes)
        };
        let end = bytes.len() - waiting;
        let rollback = self
            .percent
            .checkpoint(end - offset, matcher.percent.window());
        let mut runs = self.runs.clone();
        while offset < end {
            let token = Token::at(&bytes[..end], offset);
            let before = state;
            let mut record = |span, name| Run::insert(&mut runs, span, name);
            while offset < token.end {
                matcher.live_at(state, bytes, offset, true, &mut record);
                state = matcher.advance(state, bytes[offset]);
                offset += 1;
                matcher.live_at(state, bytes, offset, false, &mut record);
            }
            self.percent.step(matcher, before, bytes, token, record);
        }

        let safe = if finishing {
            end
        } else {
            matcher.safe(&self.pending[..end], &self.percent, waiting)
        };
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

        self.waiting = waiting;
        self.state = state;
        self.runs = runs;
        Ok(self.release(count, cut))
    }

    fn release(&mut self, count: usize, cut: usize) -> String {
        let mut out = String::new();
        self.percent
            .release(cut, self.redactor.matcher.percent.window());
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
        let mut out = self.accept("", true)?;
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
