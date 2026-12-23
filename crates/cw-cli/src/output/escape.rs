//! Stored text reaches a terminal or a pipe as text, never as terminal
//! control.
//!
//! A value can hold any character a user, a file or another program put in
//! it, including ESC, BEL and CR. Every control character becomes a visible
//! escape (`\n`, `\t`, `\r`, else `\u{1b}`), so a value cannot move the
//! cursor, change the colour, or break a tab-separated line in two.
//!
//! Some characters are not controls and still change how a line reads, so
//! they are escaped the same way:
//!
//! - the line and paragraph separators, U+2028 and U+2029, which many
//!   terminals, editors and log viewers show as a line break, so one value
//!   would read as two lines;
//! - the bidirectional formatting characters, U+061C, U+200E, U+200F, U+202A
//!   to U+202E and U+2066 to U+2069, which reorder the text shown after them,
//!   so a value would display as other text than it holds.
//!
//! Other invisible characters stay: a zero-width joiner or a variation
//! selector shapes the character beside it and moves nothing else.
//!
//! JSON output does not pass through [`escape`]: [`escape_json`] finishes
//! what its encoder leaves, DEL, the C1 controls and the characters above,
//! so the same characters are escaped in every mode.

use std::borrow::Cow;
use std::fmt::Write as _;

/// `value` with every control character, line or paragraph separator and
/// bidirectional formatting character written as a visible escape.
///
/// Borrows when there is nothing to escape.
#[must_use]
pub fn escape(value: &str) -> Cow<'_, str> {
    escape_except(value, &[])
}

/// `text` escaped, except for line breaks and tabs: the text of a detail view,
/// which keeps its layout. A notice or an error message is one line and goes
/// through [`escape`].
pub(crate) fn escape_text(text: &str) -> Cow<'_, str> {
    escape_except(text, &['\n', '\t'])
}

/// `json`, a document `serde_json` wrote, with DEL (U+007F), the C1 controls
/// (U+0080 to U+009F) and every separator or bidirectional formatting
/// character [`escape`] escapes written as `\uXXXX`.
///
/// `serde_json` escapes only U+0000 to U+001F. The characters changed here
/// are not JSON syntax, so they can only be inside a string, where `\uXXXX`
/// reads back as the same character; every other byte is untouched. Borrows
/// when there is nothing to escape.
pub(crate) fn escape_json(json: &str) -> Cow<'_, str> {
    let needs =
        |character: char| matches!(character, '\u{7f}'..='\u{9f}') || reshapes_line(character);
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

/// Whether [`escape`] writes `character` as an escape: a control character,
/// or one that [`reshapes_line`].
pub(super) fn is_escaped(character: char) -> bool {
    character.is_control() || reshapes_line(character)
}

/// Whether `character`, which is not a control character, breaks the line it
/// is in or reorders the text shown after it: U+2028 and U+2029, and the
/// bidirectional formatting characters.
fn reshapes_line(character: char) -> bool {
    matches!(
        character,
        '\u{61c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
    )
}

fn escape_except<'a>(value: &'a str, keep: &[char]) -> Cow<'a, str> {
    let needs = |character: char| is_escaped(character) && !keep.contains(&character);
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
