//! Sample marker behavior before exposing an immutable redactor.

#[cfg(feature = "json")]
mod json;

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::{Error, Redactor};

#[cfg(feature = "json")]
pub use json::Keys;

type Callback = dyn Fn(&str, usize) -> String + Send + Sync;

/// Renders a public label and the original span length in bytes.
/// The callback must be deterministic, safe in context and stable when
/// rendered at its own output length. Context rules recognize one to three
/// stars, `[REDACTED]`, `[REDACTED:label]`, `[redacted:label]` and
/// `[REDACTED_label]`. Labels here use ASCII letters, digits, dots, hyphens
/// and underscores. Build-time sampling is not a proof.
#[derive(Clone)]
pub struct Marker(Arc<Callback>);

impl Marker {
    /// Use a caller-supplied rendering of each label.
    pub fn new(callback: impl Fn(&str, usize) -> String + Send + Sync + 'static) -> Self {
        Self(Arc::new(callback))
    }

    pub(crate) fn render(&self, label: &str, length: usize) -> String {
        (self.0)(label, length)
    }
}

impl Default for Marker {
    fn default() -> Self {
        Self::new(|label, _| format!("[REDACTED:{label}]"))
    }
}

impl Redactor {
    pub(crate) fn check_markers(&self) -> Result<(), Error> {
        let names = self
            .matcher
            .values
            .forms
            .values()
            .flat_map(|roles| roles.values().map(String::as_str));
        let labels: BTreeSet<_> = self
            .rules
            .labels()
            .chain(names)
            .chain(["credential"])
            .collect();
        let mut seen = BTreeSet::new();
        for label in labels {
            for size in 1..=64 {
                let marker = self.marker.render(label, size);
                if marker.is_empty() || self.marker.render(label, marker.len()) != marker {
                    return Err(Error::Marker);
                }
                if seen.insert(marker.clone()) {
                    self.check_context(&marker)?;
                }
            }
        }
        Ok(())
    }

    fn check_context(&self, marker: &str) -> Result<(), Error> {
        for (left, right) in [
            ("", ""),
            ("Authorization: ", ""),
            ("api_key=", ""),
            ("api_key='", "'"),
            ("AWS_SECRET_ACCESS_KEY=", ""),
            ("Bearer ", ""),
            ("{\"api_key\":\"", "\"}"),
            ("?key=", "&"),
            ("https://name:", "@host"),
        ] {
            let text = format!("{left}{marker}{right}");
            let span = left.len()..left.len() + marker.len();
            if self
                .scan(&text)
                .iter()
                .any(|hit| hit.span.start < span.end && hit.span.end > span.start)
            {
                return Err(Error::Marker);
            }
        }
        Ok(())
    }
}
