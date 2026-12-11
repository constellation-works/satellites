//! Stored text reaches a terminal or a pipe as text, never as terminal
//! control.
//!
//! A value can hold any character a user, a file or another program put in
//! it, including ESC, BEL and CR. Every control character becomes a visible
//! escape (`\n`, `\t`, `\r`, else `\u{1b}`), so a value cannot move the
//! cursor, change the colour, or break a tab-separated line in two. JSON
//! output does not pass through here: [`escape_json`] finishes what its
//! encoder leaves, DEL and the C1 controls, so the same characters are
//! escaped in every mode.

use std::borrow::Cow;
use std::fmt::Write as _;

/// `value` with every control character written as a visible escape.
///
/// Borrows when there is nothing to escape.
#[must_use]
pub fn escape(value: &str) -> Cow<'_, str> {
    escape_except(value, &[])
}

/// `text` escaped, except for line breaks and tabs: free text that keeps its
/// layout, such as a notice or an error message.
pub(crate) fn escape_text(text: &str) -> Cow<'_, str> {
    escape_except(text, &['\n', '\t'])
}

/// `json`, a document `serde_json` wrote, with DEL (U+007F) and the C1
/// controls (U+0080 to U+009F) written as `\u00XX`.
///
/// `serde_json` escapes only U+0000 to U+001F. The characters changed here
/// are not JSON syntax, so they can only be inside a string, where `\u00XX`
/// reads back as the same character; every other byte is untouched. Borrows
/// when there is nothing to escape.
pub(crate) fn escape_json(json: &str) -> Cow<'_, str> {
    let needs = |character: char| matches!(character, '\u{7f}'..='\u{9f}');
    if !json.chars().any(needs) {
        return Cow::Borrowed(json);
    }
    let mut out = String::with_capacity(json.len() + 8);
    for character in json.chars() {
        if needs(character) {
            let _ = write!(out, "\\u{:04x}", u32::from(character));
        } else {
            out.push(character);
        }
    }
    Cow::Owned(out)
}

fn escape_except<'a>(value: &'a str, keep: &[char]) -> Cow<'a, str> {
    let needs = |character: char| character.is_control() && !keep.contains(&character);
    if !value.chars().any(needs) {
        return Cow::Borrowed(value);
    }
    let mut out = String::with_capacity(value.len() + 8);
    for character in value.chars() {
        if !needs(character) {
            out.push(character);
            continue;
        }
        match character {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => {
                let _ = write!(out, "\\u{{{:x}}}", u32::from(other));
            }
        }
    }
    Cow::Owned(out)
}
