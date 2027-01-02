//! Rules identify only the credential capture within its surrounding context.

mod builtin;
mod quote;

use regex::Regex;
use std::collections::BTreeSet;
use std::ops::Range;

use crate::{Error, Finding};
use quote::{Quotes, Value};

pub(crate) use builtin::ends;

/// The precision-oriented profile for prose.
#[derive(Clone, Copy, Debug, Default)]
pub enum Profile {
    /// Use context and provider rules without generic entropy detection.
    #[default]
    Strict,
}

/// Optional infrastructure identifiers are kept separate from credentials.
#[derive(Clone, Copy, Debug)]
pub enum Group {
    /// Include SSH fingerprints, key comments and connections.
    SshIdentifier,
}

/// A regex and the index of its secret capture. Use zero for the whole match.
#[derive(Clone)]
pub struct Rule {
    pub(crate) id: String,
    pub(crate) label: String,
    pattern: String,
    capture: usize,
    keywords: &'static [&'static str],
    token: bool,
    context: bool,
    quoted: bool,
}

impl Rule {
    /// Supply public identifiers, a Rust regex, and the capture to mask.
    /// Validation happens when the redactor is built.
    pub fn new(id: &str, label: &str, pattern: &str, capture: usize) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            pattern: pattern.to_owned(),
            capture,
            keywords: &[],
            token: false,
            context: false,
            quoted: false,
        }
    }
}

pub(crate) struct Rules {
    entries: Vec<(Rule, Regex, Regex)>,
    full_url: Regex,
    identifier: Regex,
}

impl Rules {
    pub(crate) fn compile(extra: Vec<Rule>, ssh: bool) -> Result<Self, Error> {
        let mut seen = BTreeSet::new();
        let mut rules = Vec::new();
        for rule in builtin::rules(ssh).into_iter().chain(extra) {
            if !seen.insert(rule.id.clone()) {
                return Err(Error::DuplicateRule);
            }
            let pattern = Regex::new(&rule.pattern).map_err(|_| Error::InvalidRule)?;
            if rule.id.is_empty()
                || rule.label.is_empty()
                || rule.capture >= pattern.captures_len()
                || pattern.is_match("")
            {
                return Err(Error::InvalidRule);
            }
            let anchored = Regex::new(&format!(r"\A(?:{})", rule.pattern))
                // A trailing extended-mode comment swallows the closing
                // parenthesis. End it with a newline only on that failure:
                // outside extended mode the newline would match literally.
                .or_else(|_| Regex::new(&format!("\\A(?:{}\n)", rule.pattern)))
                .map_err(|_| Error::InvalidRule)?;
            rules.push((rule, pattern, anchored));
        }
        Ok(Self {
            entries: rules,
            full_url: Regex::new(
                r"^[A-Za-z][A-Za-z0-9+.-]*://[^/\s:?#]+:[^/\s?#]+@[^@/\s?#]+(?:[/?#]\S*)?$",
            )
            .map_err(|_| Error::InvalidRule)?,
            identifier: Regex::new(r"[\p{XID_Continue}\p{N}-]").map_err(|_| Error::InvalidRule)?,
        })
    }

    pub(crate) fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(rule, _, _)| rule.id.as_str())
    }

    pub(crate) fn labels(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(rule, _, _)| rule.label.as_str())
    }

    pub(crate) fn identifier(&self, ch: char) -> bool {
        self.identifier.is_match(ch.encode_utf8(&mut [0; 4]))
    }

    // Rule IDs are unique at compile time. A live label can share an ID.
    pub(crate) fn token(&self, hit: &Finding) -> bool {
        !hit.live
            && self
                .entries
                .iter()
                .any(|(rule, _, _)| rule.token && rule.id == hit.id)
    }

    // A provider rule can accept a scalar that is not an identifier character.
    pub(crate) fn continues(&self, hit: &Finding, token: &str, next: char) -> bool {
        let text = format!("{token}{next}");
        self.entries
            .iter()
            .filter(|(rule, _, _)| rule.token && rule.id == hit.id)
            .filter_map(|(_, _, anchored)| anchored.find(&text))
            .any(|found| found.end() == text.len())
    }

    pub(crate) fn credential(&self, text: &str) -> bool {
        self.full_url.is_match(text)
            || self.entries.iter().any(|(rule, pattern, _)| {
                (rule.token || rule.id == "aws-assignment")
                    && pattern
                        .find(text)
                        .is_some_and(|hit| hit.range() == (0..text.len()))
            })
    }

    pub(crate) fn keywords(&self) -> impl Iterator<Item = &'static [&'static str]> + '_ {
        self.entries.iter().map(|(rule, _, _)| rule.keywords)
    }

    pub(crate) fn find(
        &self,
        text: &str,
        active: &[bool],
        live: &[Finding],
        whole: &Range<usize>,
        found: &mut Vec<Finding>,
    ) {
        let mut values = Vec::new();
        for ((rule, pattern, _), enabled) in self.entries.iter().zip(active) {
            if !enabled {
                continue;
            }
            if !rule.quoted {
                for captures in pattern.captures_iter(text) {
                    found.extend(self.capture(rule, &captures, text, 0, live));
                }
                continue;
            }
            // The quote that ends a value can also open the next one, so
            // search again from the opening quote and not from the end of the
            // match. A key stands before that quote, so this advances.
            let mut start = 0;
            let mut past = 0;
            while let Some(captures) = pattern.captures_at(text, start) {
                let Some(hit) = secret(rule, &captures) else {
                    break;
                };
                start = hit.start() - 1;
                let apart = captures.get_match().start() >= past;
                if apart {
                    past = captures.get_match().end();
                }
                let span = hit.range();
                values.push((
                    Value { span, apart },
                    self.capture(rule, &captures, text, 0, live),
                ));
            }
        }
        // The quote that ends a complete value can look like the start of the
        // next one. Drop a match that took only the public text after it.
        values.sort_by_key(|(value, _)| value.span.start);
        let mut quotes = None;
        let mut closed: [Option<Value>; 2] = [None, None];
        for (value, hit) in values {
            let mut passed = closed
                .iter()
                .flatten()
                .filter(|outer| outer.passed_by(&value))
                .peekable();
            let public = passed.peek().is_some()
                && passed.all(|outer| {
                    // The opening and closing quotes are on a complete line.
                    whole.start < outer.span.start
                        && outer.span.end < whole.end
                        && outer.followed_by(&value, text)
                        && quotes
                            .get_or_insert_with(|| Quotes::new(text))
                            .close(text, &outer.span)
                });
            if public {
                continue;
            }
            // Keep the last complete value in each quote style.
            let quote = &text[value.span.start - 1..value.span.start];
            if text[value.span.end..].starts_with(quote) {
                closed[usize::from(quote == "\"")] = Some(value);
            }
            found.extend(hit);
        }
    }

    // Hiding a prefix can expose a credential with a second registration
    // inside it. Keep its original alphabet, delimiters and length intact.
    pub(crate) fn exposed(
        &self,
        text: &str,
        offset: usize,
        active: &[bool],
        live: &[Finding],
        found: &mut Vec<Finding>,
    ) {
        let suffix = &text[offset..];
        if suffix.is_empty() {
            return;
        }
        for ((rule, _, anchored), enabled) in self.entries.iter().zip(active) {
            if !enabled {
                continue;
            }
            if let Some(captures) = anchored.captures(suffix) {
                found.extend(self.capture(rule, &captures, suffix, offset, live));
            }
        }
    }

    fn capture(
        &self,
        rule: &Rule,
        captures: &regex::Captures<'_>,
        text: &str,
        offset: usize,
        live: &[Finding],
    ) -> Option<Finding> {
        let hit = if rule.context {
            secret(rule, captures)?
        } else {
            captures.get(rule.capture)?
        };
        if hit.is_empty() || (rule.context && is_marker(hit.as_str())) {
            return None;
        }
        let glued = |ch| self.identifier(ch);
        if rule.token {
            // A following live span will render as a delimiter. Check the
            // original token before any internal literals are replaced.
            let joined = text[hit.end()..].chars().next().is_some_and(glued)
                && live
                    .binary_search_by_key(&(offset + hit.end()), |item| item.span.start)
                    .is_err();
            if joined || text[..hit.start()].chars().next_back().is_some_and(glued) {
                return None;
            }
        }
        Some(Finding {
            span: offset + hit.start()..offset + hit.end(),
            id: rule.id.clone(),
            label: rule.label.clone(),
            live: false,
        })
    }
}

// A built-in context rule may capture its secret in one of several groups,
// one for each way the value can end.
fn secret<'a>(rule: &Rule, captures: &regex::Captures<'a>) -> Option<regex::Match<'a>> {
    captures.iter().skip(rule.capture).flatten().next()
}

fn is_marker(text: &str) -> bool {
    if matches!(text, "*" | "**" | "***") {
        return true;
    }
    let Some(body) = text
        .strip_prefix('[')
        .and_then(|body| body.strip_suffix(']'))
    else {
        return false;
    };
    let label = body
        .strip_prefix("REDACTED:")
        .or_else(|| body.strip_prefix("redacted:"))
        .or_else(|| body.strip_prefix("REDACTED_"));
    body == "REDACTED"
        || label.is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
        })
}
