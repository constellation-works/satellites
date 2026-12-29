//! Eligibility of discovered values and their compiled spellings.

mod form;
mod percent;

use std::collections::BTreeMap;

use crate::Error;

pub(crate) use form::Edges;
pub(crate) use percent::{PercentMatcher, PercentState};

const ORDINARY: [&str; 25] = [
    "user",
    "true",
    "false",
    "none",
    "null",
    "root",
    "main",
    "test",
    "prod",
    "local",
    "auto",
    "authentication",
    "authorization",
    "credential",
    "credentials",
    "definitely",
    "development",
    "example",
    "password",
    "passwords",
    "placeholder",
    "production",
    "secret",
    "secrets",
    "token",
];

/// Filters for values discovered by name. Explicit registrations bypass them.
#[derive(Clone, Copy, Debug)]
pub struct Eligibility {
    /// Minimum Unicode scalar count after trimming. Defaults to eight.
    pub min_chars: usize,
}

impl Eligibility {
    pub(crate) fn accepts(self, value: &str) -> bool {
        if value.len() < 12 && value.bytes().all(|byte| byte.is_ascii_digit()) {
            return false;
        }
        value.chars().count() >= self.min_chars
            && !ORDINARY.iter().any(|word| value.eq_ignore_ascii_case(word))
    }
}

impl Default for Eligibility {
    fn default() -> Self {
        Self { min_chars: 8 }
    }
}

#[derive(Clone, Default)]
pub(crate) struct Values {
    pub(crate) forms: BTreeMap<String, BTreeMap<Edges, String>>,
    pub(crate) raw: BTreeMap<String, String>,
}

impl Values {
    pub(crate) fn add(&mut self, name: &str, value: &str) -> Result<(), Error> {
        if name.is_empty() {
            return Err(Error::EmptyName);
        }
        if value.is_empty() {
            return Err(Error::EmptyValue);
        }
        let raw_winner = self
            .raw
            .entry(value.to_owned())
            .or_insert_with(|| name.to_owned());
        if name < raw_winner.as_str() {
            name.clone_into(raw_winner);
        }
        form::visit(value, |spelling, edges| {
            let winner = self
                .forms
                .entry(spelling)
                .or_default()
                .entry(edges)
                .or_insert_with(|| name.to_owned());
            if name < winner.as_str() {
                name.clone_into(winner);
            }
        })
    }
}

/// Identify names likely to carry credentials. Pass known session metadata
/// names as exceptions. Other credential indicators still take precedence.
pub fn secret_name(name: &str, session_metadata: &[&str]) -> bool {
    let upper = name.to_ascii_uppercase();
    let metadata = upper.starts_with("XDG_SESSION_")
        || session_metadata
            .iter()
            .any(|item| item.eq_ignore_ascii_case(name));
    [
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "PASSCODE",
        "API_KEY",
        "PRIVATE",
        "CREDENTIAL",
        "COOKIE",
        "BEARER",
    ]
    .iter()
    .any(|term| upper.contains(term))
        || upper.ends_with("_KEY")
        || (upper.contains("SESSION") && (upper.contains("KEY") || !metadata))
        || upper
            .split(|ch: char| !ch.is_ascii_alphanumeric())
            .any(|segment| {
                !matches!(segment, "AUTHOR" | "AUTHORS" | "AUTHORED")
                    && (segment.starts_with("AUTH") || segment.ends_with("AUTH"))
            })
}
