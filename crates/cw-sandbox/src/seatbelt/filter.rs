//! SBPL text for one path or one rule: escaping, and the filter a rule
//! compiles to.
//!
//! Seatbelt compares physical paths, so every path the crate writes is
//! resolved first and then escaped. A rule with no wildcard, or with one
//! trailing `/**`, becomes `(subpath ROOT)`; any other glob becomes a
//! `(regex ...)` over the whole path.

use regex::Regex;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::path::physical;

/// The positive write rules that came from one policy root.
///
/// A rule in `rules` grants what it was written to grant and nothing a link
/// redirects it to: its literal prefix must be its own physical path, and
/// lie under `root`. Rules the caller added from elsewhere are not listed,
/// and are resolved to their physical paths instead.
#[derive(Debug, Clone, Copy)]
pub struct WriteScope<'a> {
    /// The canonical root the listed rules were resolved from.
    pub root: &'a Path,
    /// The listed rules, exactly as they appear in the write rules.
    pub rules: &'a [String],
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
    Ok(physical(path).starts_with(subpath_root(&physical_rule("deny rule", rule)?)))
}

/// The filter of a deny clause for `rule`, a rule body without its `!`.
pub(super) fn deny_filter(rule: &str) -> Result<String> {
    Ok(render(&physical_rule("deny rule", rule)?))
}

/// The filter of an allow clause for `rule`. A rule listed in `scope` is
/// emitted as written, after its literal prefix is shown to be its own
/// physical path under the scope's root.
pub(super) fn allow_filter(rule: &str, scope: Option<&WriteScope<'_>>) -> Result<String> {
    let Some(scope) = scope.filter(|scope| scope.rules.iter().any(|listed| listed == rule)) else {
        return Ok(render(&physical_rule("write rule", rule)?));
    };
    if !rule.starts_with('/') {
        return Err(relative("write rule", rule));
    }
    let prefix_end = rule_prefix_end(rule);
    let prefix = if prefix_end == 0 {
        Path::new("/")
    } else {
        Path::new(&rule[..prefix_end])
    };
    if !(retains_path(prefix)? && prefix.starts_with(scope.root)) {
        return Err(Error::Scope {
            path: prefix.to_path_buf(),
        });
    }
    Ok(render(rule))
}

/// The physical directory every path `rule` matches sits at or beneath, and
/// whether that directory is itself matched. A `(subpath ROOT)` clause
/// matches `ROOT`; a regex matches only entries strictly below the rule's
/// literal prefix.
pub(super) fn rule_anchor(what: &'static str, rule: &str) -> Result<(PathBuf, bool)> {
    let rule = physical_rule(what, rule)?;
    Ok((
        PathBuf::from(subpath_root(&rule)),
        rule_can_use_subpath(&rule),
    ))
}

/// The regex [`deny_filter`] emits for `rule`, compiled for matching paths
/// on disk, or `None` when the rule compiles to a `(subpath ...)` clause.
/// The pattern text is the one Seatbelt is given, so both agree on which
/// existing paths the deny reaches.
pub(super) fn glob_deny_matcher(rule: &str) -> Result<Option<Regex>> {
    let physical = physical_rule("deny rule", rule)?;
    if rule_can_use_subpath(&physical) {
        return Ok(None);
    }
    let pattern = glob_rule_to_regex(&physical);
    Regex::new(&pattern).map(Some).map_err(|error| Error::Glob {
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

fn render(rule: &str) -> String {
    if rule_can_use_subpath(rule) {
        format!("(subpath \"{}\")", escape(&subpath_root(rule)))
    } else {
        format!("(regex \"{}\")", escape(&glob_rule_to_regex(rule)))
    }
}

/// Whether `prefix` is its own physical path: every component that exists
/// is spelled as the filesystem spells it, none is a link, a dangling one
/// included, and the missing tail holds no `..`.
///
/// A link that dangles is refused and not treated as a missing name: a
/// create through it lands at the link's target.
fn retains_path(prefix: &Path) -> Result<bool> {
    let failed = |path: &Path, source| Error::io("resolve write grant", path, source);
    match prefix.canonicalize() {
        Ok(canonical) => return Ok(canonical == prefix),
        Err(error) if is_missing(&error) => {}
        Err(error) => return Err(failed(prefix, error)),
    }
    let mut ancestors: Vec<&Path> = prefix.ancestors().collect();
    ancestors.reverse();
    let mut missing = false;
    for ancestor in ancestors {
        if missing {
            // Nothing below a missing name exists, so only its spelling can
            // differ from the physical path.
            if ancestor.file_name().is_none() {
                return Ok(false);
            }
            continue;
        }
        match ancestor.symlink_metadata() {
            Ok(metadata) if metadata.file_type().is_symlink() => return Ok(false),
            Ok(_) => match ancestor.canonicalize() {
                Ok(canonical) if canonical == ancestor => {}
                Ok(_) => return Ok(false),
                Err(error) if is_missing(&error) => missing = true,
                Err(error) => return Err(failed(ancestor, error)),
            },
            Err(error) if is_missing(&error) => missing = true,
            Err(error) => return Err(failed(ancestor, error)),
        }
    }
    Ok(true)
}

fn is_missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Resolve only the literal directory above the first wildcard: the
/// wildcard and the names it may match later stay in the emitted regex. On
/// macOS this turns `/var/folders/**/.env` into a deny rooted at
/// `/private/var/folders` before any `.env` exists.
fn physical_rule(what: &'static str, rule: &str) -> Result<String> {
    if !rule.starts_with('/') {
        return Err(relative(what, rule));
    }
    let prefix_end = rule_prefix_end(rule);
    if prefix_end == 0 {
        return Ok(rule.to_owned());
    }
    let resolved = physical(Path::new(&rule[..prefix_end]));
    Ok(format!("{}{}", text(what, &resolved)?, &rule[prefix_end..]))
}

fn rule_prefix_end(rule: &str) -> usize {
    rule.find(['*', '?'])
        .and_then(|index| rule[..index].rfind('/'))
        .unwrap_or(rule.len())
}

fn rule_can_use_subpath(rule: &str) -> bool {
    let trimmed = rule.trim_end_matches('/');
    if !contains_glob(trimmed) {
        return true;
    }
    let Some(prefix) = trimmed.strip_suffix("/**") else {
        return false;
    };
    !contains_glob(prefix)
}

fn contains_glob(value: &str) -> bool {
    value.contains('*') || value.contains('?')
}

/// The SBPL regex for a glob rule.
///
/// macOS volumes resolve names without regard to case by default, so each
/// ASCII letter becomes a two-letter class (`a` becomes `[Aa]`). The inline
/// flag `(?i)` is not used: `sandbox-exec` parses it and then refuses the
/// `^` that follows, failing the whole profile with exit 65.
fn glob_rule_to_regex(rule: &str) -> String {
    let mut out = String::from("^");
    let characters: Vec<char> = rule.chars().collect();
    let mut index = 0;
    while let Some(&character) = characters.get(index) {
        match character {
            '*' if characters.get(index + 1) == Some(&'*') => {
                if characters.get(index + 2) == Some(&'/') {
                    // Zero or more whole directory components.
                    out.push_str("([^/]+/)*");
                    index += 3;
                } else {
                    out.push_str(".*");
                    index += 2;
                }
            }
            '*' => {
                out.push_str("[^/]*");
                index += 1;
            }
            '?' => {
                out.push_str("[^/]");
                index += 1;
            }
            literal => {
                if literal.is_ascii_alphabetic() {
                    out.push('[');
                    out.push(literal.to_ascii_uppercase());
                    out.push(literal.to_ascii_lowercase());
                    out.push(']');
                } else {
                    push_regex_escaped(&mut out, literal);
                }
                index += 1;
            }
        }
    }
    out.push('$');
    out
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

/// The directory a rule's `(subpath ...)` clause names: the rule without
/// its trailing `/**`, or the deepest directory above its first wildcard.
/// Cutting at the wildcard itself would leave part of a name (`Key` for
/// `Key*`) that no path starts with.
fn subpath_root(rule: &str) -> String {
    let trimmed = rule.trim_end_matches('/');
    let trimmed = trimmed.trim_end_matches("/**");
    if let Some(index) = trimmed.find(['*', '?']) {
        let prefix = &trimmed[..index];
        let prefix = prefix.rfind('/').map_or("", |slash| &prefix[..slash]);
        if prefix.is_empty() {
            "/".to_owned()
        } else {
            prefix.to_owned()
        }
    } else if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}
