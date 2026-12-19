//! Translating one path glob into an anchored pattern.
//!
//! The grammar: `**/` is any number of leading directories, `**` is
//! anything, `*` is anything inside one segment, `?` is one character that
//! is not `/`, and every other character is itself. A rule ending in `/**`
//! matches its prefix and everything beneath it; `.` matches the empty path.

use regex::{Regex, RegexBuilder};
use std::path::Path;

use crate::error::{Error, Result};

/// One compiled path glob.
#[derive(Debug, Clone)]
pub struct Glob {
    regex: Regex,
}

impl Glob {
    /// Compile `rule`. A leading `!`, which marks a deny in a rule list, is
    /// not part of the glob and is dropped.
    ///
    /// # Errors
    ///
    /// [`Error::Glob`] when the translated pattern is refused, which only a
    /// rule too large to compile can cause.
    pub fn new(rule: &str) -> Result<Self> {
        let body = rule.strip_prefix('!').unwrap_or(rule);
        match compile(body) {
            Ok(regex) => Ok(Self { regex }),
            Err(error) => Err(Error::Glob {
                rule: body.to_owned(),
                reason: error.to_string(),
            }),
        }
    }

    /// Whether the glob matches `path`, written with `/` separators.
    #[must_use]
    pub fn matches(&self, path: &Path) -> bool {
        self.regex.is_match(&render(path))
    }

    /// Whether the glob matches `path`, taken as text.
    #[must_use]
    pub fn matches_text(&self, path: &str) -> bool {
        self.regex.is_match(path)
    }

    /// The anchored pattern the glob was translated to. Two translations of
    /// one grammar can be held equal by comparing this text.
    #[must_use]
    pub fn pattern(&self) -> &str {
        self.regex.as_str()
    }
}

/// `path` as the text a glob is matched against.
pub(crate) fn render(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn compile(rule: &str) -> Result<Regex, regex::Error> {
    if rule == "." {
        return compile_filesystem(r"^$");
    }

    if let Some(prefix) = rule.strip_suffix("/**") {
        if prefix.is_empty() {
            return compile_filesystem(r"^.*$");
        }
        // The prefix goes through the same translation as any other rule.
        // Escaping it whole would turn a `*` or `?` in it into a literal, so
        // `**/secrets/**` would match nothing and silently void a deny.
        let body = translate_body(prefix);
        return compile_filesystem(&format!("^{body}(?:/.*)?$"));
    }

    let body = translate_body(rule);
    compile_filesystem(&format!("^{body}$"))
}

/// Translate a glob into an unanchored pattern body: the segment-aware
/// operators (`**/`, `**`, `*`, `?`) are honoured and every other character
/// is escaped.
fn translate_body(rule: &str) -> String {
    let chars: Vec<char> = rule.chars().collect();
    let mut index = 0usize;
    let mut pattern = String::new();
    while index < chars.len() {
        if chars[index] == '*' {
            if index + 2 < chars.len() && chars[index + 1] == '*' && chars[index + 2] == '/' {
                pattern.push_str("(?:.*/)?");
                index += 3;
                continue;
            }
            if index + 1 < chars.len() && chars[index + 1] == '*' {
                pattern.push_str(".*");
                index += 2;
                continue;
            }
            pattern.push_str("[^/]*");
            index += 1;
            continue;
        }

        if chars[index] == '?' {
            pattern.push_str("[^/]");
            index += 1;
            continue;
        }

        pattern.push_str(&regex::escape(&chars[index].to_string()));
        index += 1;
    }
    pattern
}

fn compile_filesystem(pattern: &str) -> Result<Regex, regex::Error> {
    // A glob is matched with the target filesystem's case identity. `**`
    // becomes `.*`, and `.` does not match a newline unless asked, while `*`
    // and `?` become `[^/]` and already do. A newline is not a separator.
    RegexBuilder::new(pattern)
        .case_insensitive(cfg!(any(target_os = "macos", windows)))
        .dot_matches_new_line(true)
        .build()
}
