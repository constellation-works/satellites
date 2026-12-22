//! Translating one path glob into an anchored pattern.
//!
//! The grammar: `**/` is any number of leading directories, `**` is
//! anything, `*` is anything inside one segment, `?` is one character that
//! is not `/`, and every other character is itself. A rule ending in `/**`
//! matches its prefix and everything beneath it; `.` matches the empty path.
//!
//! A path is matched character by character, and `/` is the separator of a
//! rule. On Unix a backslash in a path is a character of its name; on
//! Windows, where it separates, each one in a path is read as `/`. A rule is
//! never rewritten. A byte that is not part of UTF-8 text counts as one
//! character that no rule can spell, so `*`, `?` and `**` cover it and no
//! literal does: a name that is not UTF-8 is never taken for a name that is.

use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::path::Path;

use crate::error::{Error, Result};

/// The pattern for a NUL written in a rule: it matches nothing.
const NEVER: &str = r"[^\s\S]";

/// What one byte that is not UTF-8 text is matched as.
///
/// No path holds a NUL, so no real name reads as this, and a NUL written in
/// a rule matches nothing, so no rule spells it. Only a wildcard matches
/// it. The replacement character would not do: U+FFFD is a character a file
/// can be named with and a rule can hold.
const NOT_TEXT: char = '\0';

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

    /// Whether the glob matches `path`.
    ///
    /// On Unix `/` is the only separator, and a backslash is a character of
    /// a name. On Windows each backslash in `path` is read as `/` before
    /// matching, so write `/` in a rule: a backslash there is not a
    /// separator. `?` matches one character, however many bytes encode it. A
    /// byte that is not part of UTF-8 text counts as one character: `*`,
    /// `?` and `**` match it, and nothing written in a rule does.
    #[must_use]
    pub fn matches(&self, path: &Path) -> bool {
        self.regex.is_match(&render(path))
    }

    /// Whether the glob matches `path`, taken as text. The text is matched
    /// as given: no backslash is read as `/`, on any platform. A NUL in the
    /// text is matched as a byte that is not UTF-8 is: by a wildcard only.
    #[must_use]
    pub fn matches_text(&self, path: &str) -> bool {
        self.regex.is_match(path)
    }

    /// The anchored pattern the glob was translated to. Two translations of
    /// one grammar can be held equal by comparing this text. The text itself
    /// may change in any release.
    #[must_use]
    pub fn pattern(&self) -> &str {
        self.regex.as_str()
    }
}

/// `path` as the text a glob is matched against.
///
/// On the hosts this crate confines, Linux and macOS, `/` is the only
/// separator and a backslash is an ordinary byte of a name. Reading it as
/// `/` there would split one name into two segments, and a rule such as
/// `*.env` would then miss a file named `a\b.env`. Only Windows, where it is
/// the separator, has it read so.
///
/// Each byte that is not part of UTF-8 text becomes one [`NOT_TEXT`].
pub(crate) fn render(path: &Path) -> Cow<'_, str> {
    let text = match path.to_str() {
        Some(text) => Cow::Borrowed(text),
        None => {
            let bytes = path.as_os_str().as_encoded_bytes();
            let mut text = String::with_capacity(bytes.len());
            for chunk in bytes.utf8_chunks() {
                text.push_str(chunk.valid());
                text.extend(chunk.invalid().iter().map(|_byte| NOT_TEXT));
            }
            Cow::Owned(text)
        }
    };
    if cfg!(windows) {
        Cow::Owned(text.replace('\\', "/"))
    } else {
        text
    }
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
/// operators (`**/`, `**`, `*`, `?`) are honoured, a NUL matches nothing and
/// every other character is escaped.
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

        if chars[index] == NOT_TEXT {
            // A path is matched with one NUL for each byte that is not
            // UTF-8. Written in a rule it must not match those: the rule
            // would name every such byte at once, and no path holds a NUL.
            pattern.push_str(NEVER);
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
