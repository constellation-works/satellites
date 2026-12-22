//! SBPL text for one path or one rule: escaping, and the filter a rule
//! compiles to.
//!
//! Seatbelt compares physical paths, so every path the crate writes is
//! resolved first and then escaped. A rule with no wildcard, or with one
//! trailing `/**`, becomes `(subpath ROOT)`; any other glob becomes a
//! `(regex ...)` over the whole path.

use regex::{Regex, RegexBuilder};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::path::{keeps_place, physical};
use crate::rule::WriteScope;

/// What a rule ends in when it matches a path and everything beneath it.
const SUBTREE: &str = "/**";

/// A rule split at the directory above its first wildcard.
///
/// The two parts are read differently and are never joined back into one
/// rule: a `*` or a `?` in `prefix` is a character of a name, as it is when
/// a link resolves to a directory named with one, and only `tail` holds
/// wildcards.
struct SplitRule<'a> {
    /// The literal directory, without a trailing `/`: empty for the root.
    prefix: String,
    /// The rest of the rule, without a trailing `/`: empty, or a `/` and
    /// what follows it from the first component with a wildcard.
    tail: &'a str,
}

impl<'a> SplitRule<'a> {
    /// Split `rule` and leave its prefix as it is spelled.
    fn as_written(what: &'static str, rule: &'a str) -> Result<Self> {
        if !rule.starts_with('/') {
            return Err(relative(what, rule));
        }
        let rule = rule.trim_end_matches('/');
        let end = rule
            .find(['*', '?'])
            .and_then(|index| rule[..index].rfind('/'))
            .unwrap_or(rule.len());
        let (prefix, tail) = rule.split_at(end);
        Ok(Self {
            prefix: prefix.trim_end_matches('/').to_owned(),
            tail,
        })
    }

    /// Split `rule` and resolve its prefix. The wildcards and the names they
    /// may match later stay in the emitted regex. On macOS this turns
    /// `/var/folders/**/.env` into a deny rooted at `/private/var/folders`
    /// before any `.env` exists.
    fn physical(what: &'static str, rule: &'a str) -> Result<Self> {
        let mut split = Self::as_written(what, rule)?;
        if !split.prefix.is_empty() {
            let resolved = physical(Path::new(&split.prefix));
            text(what, &resolved)?
                .trim_end_matches('/')
                .clone_into(&mut split.prefix);
        }
        Ok(split)
    }

    /// The deepest directory above the first wildcard, which for a rule that
    /// is a subpath is the path it names.
    fn anchor(&self) -> &str {
        if self.prefix.is_empty() {
            "/"
        } else {
            &self.prefix
        }
    }

    /// Whether the rule matches exactly its anchor and what is beneath it.
    fn is_subpath(&self) -> bool {
        self.tail.is_empty() || self.tail == SUBTREE
    }

    fn render(&self) -> String {
        if self.is_subpath() {
            format!("(subpath \"{}\")", escape(self.anchor()))
        } else {
            format!("(regex \"{}\")", escape(&self.regex()))
        }
    }

    /// The SBPL regex for a rule with a wildcard. One that ends in `/**`
    /// matches the path before it too, as `(subpath ...)` and
    /// [`Glob`](crate::rule::Glob) do.
    fn regex(&self) -> String {
        let mut out = String::from("^");
        for character in self.prefix.chars() {
            push_literal(&mut out, character);
        }
        match self.tail.strip_suffix(SUBTREE) {
            Some(tail) => {
                push_glob(&mut out, tail);
                out.push_str("(/.*)?");
            }
            None => push_glob(&mut out, self.tail),
        }
        out.push('$');
        out
    }
}

/// Escape `value` for an SBPL string literal: a backslash and a double
/// quote each get a backslash. Nothing else is changed.
#[must_use]
pub fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Escape `value` so that an SBPL regex matches it as written: every
/// character the regex reads as an operator gets a backslash, `*` and `?`
/// among them, which in a regex are quantifiers and not this crate's
/// wildcards. The result still needs [`escape`] before it goes into a
/// string literal.
#[must_use]
pub fn regex_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        push_regex_escaped(&mut out, character);
    }
    out
}

/// `(subpath "...")` for the physical location of `path`: the path and
/// everything beneath it.
///
/// # Errors
///
/// [`Error::Relative`] for a relative path and [`Error::NotText`] for a
/// physical path that is not UTF-8.
pub fn subpath(path: &Path) -> Result<String> {
    Ok(format!(
        "(subpath \"{}\")",
        escape(&physical_text("path", path)?)
    ))
}

/// `(literal "...")` for the physical location of `path`: that one entry.
///
/// # Errors
///
/// As [`subpath`].
pub fn literal(path: &Path) -> Result<String> {
    Ok(format!(
        "(literal \"{}\")",
        escape(&physical_text("path", path)?)
    ))
}

/// Whether the deny clause compiled from `rule` reaches `path` itself: the
/// rule denies `path` or a directory above it.
///
/// Exact for a rule with no wildcard and for a trailing `/**`. For any
/// other glob it answers for the whole directory above the first wildcard,
/// which the regex may match only in part: it can say yes where the clause
/// does not reach, never no where it does.
///
/// # Errors
///
/// [`Error::Relative`] for a relative rule and [`Error::NotText`] when the
/// rule's physical prefix is not UTF-8.
pub fn deny_rule_reaches(rule: &str, path: &Path) -> Result<bool> {
    Ok(physical(path).starts_with(SplitRule::physical("deny rule", rule)?.anchor()))
}

/// The filter of a deny clause for `rule`, a rule body without its `!`.
pub(super) fn deny_filter(rule: &str) -> Result<String> {
    Ok(SplitRule::physical("deny rule", rule)?.render())
}

/// The filter of an allow clause for `rule`. A rule listed in `scope` is
/// emitted as written, after its literal prefix is shown to be its own
/// physical path under the scope's root.
pub(super) fn allow_filter(rule: &str, scope: Option<&WriteScope<'_>>) -> Result<String> {
    let Some(scope) = scope.filter(|scope| scope.lists(rule)) else {
        return Ok(SplitRule::physical("write rule", rule)?.render());
    };
    let split = SplitRule::as_written("write rule", rule)?;
    let prefix = Path::new(split.anchor());
    if !(keeps_place(prefix)? && prefix.starts_with(scope.root)) {
        return Err(Error::Scope {
            path: prefix.to_path_buf(),
        });
    }
    Ok(split.render())
}

/// The physical directory every path `rule` matches sits at or beneath, and
/// whether that directory is itself matched. A `(subpath ROOT)` clause
/// matches `ROOT`; a regex matches only entries strictly below the rule's
/// literal prefix.
pub(super) fn rule_anchor(what: &'static str, rule: &str) -> Result<(PathBuf, bool)> {
    let split = SplitRule::physical(what, rule)?;
    Ok((PathBuf::from(split.anchor()), split.is_subpath()))
}

/// The regex [`deny_filter`] emits for `rule`, compiled for matching paths
/// on disk, or `None` when the rule compiles to a `(subpath ...)` clause.
/// The pattern text is the one Seatbelt is given, so both agree on which
/// existing paths the deny reaches.
pub(super) fn glob_deny_matcher(rule: &str) -> Result<Option<Regex>> {
    let split = SplitRule::physical("deny rule", rule)?;
    if split.is_subpath() {
        return Ok(None);
    }
    let pattern = split.regex();
    // Match as Seatbelt does: its `.` matches a newline, which a name may
    // hold, and it folds the case of letters outside ASCII, which the
    // pattern does not spell out.
    RegexBuilder::new(&pattern)
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .build()
        .map(Some)
        .map_err(|error| Error::Glob {
            rule: rule.to_owned(),
            reason: format!("it compiled to the invalid regex `{pattern}`: {error}"),
        })
}

/// `path` as text, for a path that is already physical.
pub(super) fn text<'a>(what: &'static str, path: &'a Path) -> Result<&'a str> {
    path.to_str().ok_or_else(|| Error::NotText {
        what,
        path: path.to_path_buf(),
    })
}

/// The physical location of `path`, as text.
pub(super) fn physical_text(what: &'static str, path: &Path) -> Result<String> {
    if !path.is_absolute() {
        return Err(Error::Relative {
            what,
            path: path.to_path_buf(),
        });
    }
    Ok(text(what, &physical(path))?.to_owned())
}

fn relative(what: &'static str, rule: &str) -> Error {
    Error::Relative {
        what,
        path: PathBuf::from(rule),
    }
}

/// Append the regex for the wildcard part of a rule.
fn push_glob(out: &mut String, glob: &str) {
    let mut characters = glob.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '*' if characters.next_if_eq(&'*').is_some() => {
                if characters.next_if_eq(&'/').is_some() {
                    // Any number of leading directories, as `Glob` reads it.
                    // After other text in a component the `/` may follow
                    // that text directly.
                    out.push_str("(.*/)?");
                } else {
                    out.push_str(".*");
                }
            }
            '*' => out.push_str("[^/]*"),
            '?' => out.push_str("[^/]"),
            literal => push_literal(out, literal),
        }
    }
}

/// Append one character of a name.
///
/// macOS volumes resolve names without regard to case by default, so each
/// ASCII letter becomes a two-letter class (`a` becomes `[Aa]`). The inline
/// flag `(?i)` is not used: `sandbox-exec` parses it and then refuses the
/// `^` that follows, failing the whole profile with exit 65.
fn push_literal(out: &mut String, character: char) {
    if character.is_ascii_alphabetic() {
        out.push('[');
        out.push(character.to_ascii_uppercase());
        out.push(character.to_ascii_lowercase());
        out.push(']');
    } else {
        push_regex_escaped(out, character);
    }
}

fn push_regex_escaped(out: &mut String, character: char) {
    if matches!(
        character,
        '.' | '+' | '*' | '?' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '[' | ']' | '\\'
    ) {
        out.push('\\');
    }
    out.push(character);
}
