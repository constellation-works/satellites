//! Mask live values and credential shapes without reading host state.
//!
//! Public names and labels must never contain confidential information.
//! See the crate README for the scope of the marker checks.

mod error;
mod render;
mod rule;
mod scan;
mod stream;
mod value;

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

pub use error::Error;
#[cfg(feature = "json")]
pub use render::Keys;
pub use render::Marker;
pub use rule::{Group, Profile, Rule};
pub use scan::Finding;
pub use stream::Stream;
pub use value::{Eligibility, secret_name};

/// Accumulates registrations locally. No registration reads the environment.
#[derive(Default)]
pub struct Builder {
    pairs: Vec<(String, String)>,
    extra: Vec<Rule>,
    marker: Marker,
    ssh: bool,
    max_pending: Option<usize>,
}

impl Builder {
    /// Compile all rules and forms and validate samples of each marker.
    /// Rule compilation or validation failures return [Error::InvalidRule] or
    /// [Error::DuplicateRule]. [Error::Matcher] is returned when matcher
    /// construction fails after the rules have compiled.
    /// Suppress affected output until the complete configuration builds.
    pub fn build(self) -> Result<Redactor, Error> {
        let mut values = value::Values::default();
        for (name, raw) in self.pairs {
            values.add(&name, &raw)?;
        }
        Redactor::new(
            values,
            Arc::new(rule::Rules::compile(self.extra, self.ssh)?),
            self.marker,
            self.max_pending.unwrap_or(65_536),
        )
    }

    /// Enable the optional group for this instance.
    pub fn group(mut self, group: Group) -> Self {
        match group {
            Group::SshIdentifier => self.ssh = true,
        }
        self
    }

    /// Select a pure marker callback.
    pub fn marker(mut self, marker: Marker) -> Self {
        self.marker = marker;
        self
    }

    /// Limit original bytes retained for unfinished live matches after each push.
    /// Defaults to 65,536. Zero is valid. Line and PEM buffers are separate.
    pub fn max_pending_bytes(mut self, limit: usize) -> Self {
        self.max_pending = Some(limit);
        self
    }

    /// Check eligibility after trimming, then register the original spelling.
    pub fn named_values<N: AsRef<str>, V: AsRef<str>>(
        mut self,
        pairs: impl IntoIterator<Item = (N, V)>,
        eligibility: Eligibility,
    ) -> Self {
        for (name, raw) in pairs {
            let trimmed = raw.as_ref().trim();
            if eligibility.accepts(trimmed) {
                self = self.value(name.as_ref(), raw.as_ref());
            }
        }
        self
    }

    /// Select the strict rule set.
    pub fn profile(self, profile: Profile) -> Self {
        match profile {
            Profile::Strict => self,
        }
    }

    /// Add a project-specific rule. Duplicate identifiers are refused.
    pub fn rule(mut self, rule: Rule) -> Self {
        self.extra.push(rule);
        self
    }

    /// Register a nonempty secret under a nonempty public name, bypassing eligibility.
    pub fn value(mut self, name: &str, value: &str) -> Self {
        self.pairs.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// An immutable, cheaply cloned set of compiled detectors.
#[derive(Clone)]
pub struct Redactor {
    matcher: Arc<scan::Matcher>,
    rules: Arc<rule::Rules>,
    marker: Marker,
    max_pending: usize,
}

impl Redactor {
    fn new(
        values: value::Values,
        rules: Arc<rule::Rules>,
        marker: Marker,
        max_pending: usize,
    ) -> Result<Self, Error> {
        let built = Self {
            matcher: Arc::new(scan::Matcher::new(values, &rules)?),
            rules,
            marker,
            max_pending,
        };
        built.check_markers()?;
        Ok(built)
    }

    /// Begin a fresh strict configuration.
    pub fn builder() -> Builder {
        Builder::default()
    }

    /// Add explicit values to a new instance, sharing the compiled rule set.
    /// On [Error::Matcher] the original instance cannot protect the added values.
    /// Suppress affected output until the expanded configuration builds.
    pub fn with_values<N: AsRef<str>, V: AsRef<str>>(
        &self,
        pairs: impl IntoIterator<Item = (N, V)>,
    ) -> Result<Self, Error> {
        let mut values = self.matcher.values.clone();
        for (name, raw) in pairs {
            values.add(name.as_ref(), raw.as_ref())?;
        }
        Self::new(
            values,
            Arc::clone(&self.rules),
            self.marker.clone(),
            self.max_pending,
        )
    }

    /// Preserve invalid bytes and redact every contiguous valid UTF-8 region.
    /// A line that holds an invalid byte is cut there: quoted assignments on it
    /// are masked as in a stream segment that starts or ends inside a line.
    pub fn bytes(&self, input: &[u8]) -> Vec<u8> {
        let mut output = Vec::new();
        let mut after_invalid = false;
        for chunk in input.utf8_chunks() {
            let text = chunk.valid();
            let start = if after_invalid {
                text.find('\n').map_or(text.len(), |at| at + 1)
            } else {
                0
            };
            after_invalid = !chunk.invalid().is_empty();
            let end = if after_invalid {
                text.rfind('\n').map_or(0, |at| at + 1)
            } else {
                text.len()
            };
            output.extend_from_slice(self.redact(text, start..end).as_bytes());
            output.extend_from_slice(chunk.invalid());
        }
        output
    }

    /// Whether the input is a whole high-confidence credential.
    pub fn is_credential(&self, text: &str) -> bool {
        self.rules.credential(text)
    }

    /// Maximum byte span of one live form, including shared base64 symbols.
    /// A fully percent-encoded spelling takes three bytes per original byte.
    /// Returns zero without live values. Overlapping unions can be longer.
    pub fn max_live_value_len(&self) -> usize {
        self.matcher.longest()
    }

    /// Find merged spans in original byte coordinates without copying secret text.
    pub fn scan(&self, input: &str) -> Vec<Finding> {
        self.findings(input, 0..input.len())
    }

    /// Start a new independent UTF-8 stream using this redactor.
    pub fn stream(&self) -> Stream<'_> {
        Stream::new(self)
    }

    /// Render one marker per merged span.
    pub fn text(&self, input: &str) -> String {
        self.redact(input, 0..input.len())
    }

    // `whole` covers the lines of `input` that are complete. A line outside it
    // starts or ends beyond the text, or is interrupted.
    fn candidates(
        &self,
        input: &str,
        live: &[Finding],
        active: &[bool],
        whole: &Range<usize>,
    ) -> Vec<Finding> {
        let mut hits = Vec::new();
        self.rules.find(input, active, live, whole, &mut hits);
        if !live.is_empty() {
            // A delimiter of equal byte width preserves source offsets while
            // exposing a token immediately following a known secret.
            let mut masked = input.to_owned();
            for hit in live {
                masked.replace_range(hit.span.clone(), &"\0".repeat(hit.span.len()));
            }
            let mut extra = Vec::new();
            self.rules.find(&masked, active, &[], whole, &mut extra);
            for hit in live {
                self.rules
                    .exposed(input, hit.span.end, active, live, &mut hits);
            }
            // Original context must never extend past a delimiter hidden
            // by an overlapping registration. Only take fresh boundaries
            // from the placeholder pass. Anchored rechecks use original bytes.
            for hit in extra {
                let prior = live.partition_point(|entry| entry.span.end <= hit.span.start);
                if prior == live.len() || live[prior].span.start >= hit.span.end {
                    hits.push(hit);
                }
            }
        }
        scan::settle(input, &mut hits);
        hits
    }

    fn findings(&self, input: &str, whole: Range<usize>) -> Vec<Finding> {
        let (live, active) = self.matcher.find(input);
        let mut hits = self.candidates(input, &live, &active, &whole);
        hits.extend(live);
        scan::merge(hits)
    }

    fn redact(&self, input: &str, whole: Range<usize>) -> String {
        let mut output = String::with_capacity(input.len());
        self.render(input, self.findings(input, whole), &mut output);
        output
    }

    fn render(&self, input: &str, hits: Vec<Finding>, output: &mut String) {
        let mut cursor = 0;
        for hit in hits {
            output.push_str(&input[cursor..hit.span.start]);
            output.push_str(&self.marker.render(&hit.label, hit.span.len()));
            cursor = hit.span.end;
        }
        output.push_str(&input[cursor..]);
    }
}

impl fmt::Debug for Redactor {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: std::collections::BTreeSet<_> = self
            .matcher
            .values
            .forms
            .values()
            .flat_map(|roles| roles.values())
            .collect();
        out.debug_struct("Redactor")
            .field("names", &names)
            .field("rules", &self.rules.ids().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}
