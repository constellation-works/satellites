//! Text wrapped to a terminal's width, for a detail view.
//!
//! Width is measured in display columns on the escaped form of the text,
//! the form the sink writes, so an escaped character counts as its visible
//! escape (`\u{1b}` is six columns). A character and the zero-width characters
//! that follow it (a variation selector such as the emoji presentation selector
//! U+FE0F, a combining mark, a zero-width joiner and the character it joins)
//! are one unit, measured as a whole, so a heart plus U+FE0F is two columns and
//! is never split. The text comes back unescaped: the sink
//! escapes it, through [`super::Sink::emit_text`] or
//! [`super::Sink::emit_text_spans`].

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::escape::{escape, is_escaped};

/// The least room for text on a line at which [`wrap`] wraps at all.
const MIN_ROOM: usize = 8;

const ZWJ: char = '\u{200d}';

/// The wrapped text so far, and the room left on its last line.
struct Lines {
    out: String,
    pad: String,
    room: usize,
    /// Columns of text on the current line.
    used: usize,
}

impl Lines {
    fn next_line(&mut self) {
        self.out.push('\n');
        self.out.push_str(&self.pad);
        self.used = 0;
    }

    /// One line of the text, which holds no line break.
    fn push_line(&mut self, line: &str) {
        for (space, word) in tokens(line) {
            let space_width = str_width(space);
            let word_width = str_width(word);
            if self.used + space_width + word_width <= self.room {
                self.push(space);
                self.push(word);
                self.used += space_width + word_width;
                continue;
            }
            // Whitespace is dropped at a break, and at the start of a line
            // with no room for it.
            if self.used > 0 {
                self.next_line();
            }
            if word_width <= self.room {
                self.push(word);
                self.used = word_width;
                continue;
            }
            for unit in units(word) {
                let unit_cells = unit_width(unit);
                if self.used > 0 && self.used + unit_cells > self.room {
                    self.next_line();
                }
                self.out.push_str(unit);
                self.used += unit_cells;
            }
        }
    }

    fn push(&mut self, text: &str) {
        self.out.extend(
            text.chars()
                .map(|character| if character == '\t' { ' ' } else { character }),
        );
    }
}

/// `text` wrapped to lines of `width` display columns, for a detail view.
///
/// Every line, the first included, has `width - indent` columns for text:
/// the caller has already written `indent` columns on the first line, a
/// label for instance, and each later line starts with `indent` spaces.
///
/// - Lines break at spaces and tabs. The whitespace at a break is dropped;
///   whitespace kept inside a line is kept, a tab written as one space.
/// - The text's own line breaks are kept, and the line after each starts
///   with the indent too.
/// - A word is broken only when it alone is wider than the line.
/// - Width is measured on the escaped form the sink writes; the text is
///   returned unescaped.
/// - A character and the zero-width characters after it, such as an emoji
///   presentation sequence (a character plus U+FE0F), are measured together
///   and never split or dropped, also when a long word is broken. Room is at
///   least eight columns, so a sequence fits a line; a sequence wider than
///   the room would still be written whole on a line of its own.
///
/// With no width, or with under eight columns of room, `text` comes back
/// unchanged.
///
/// ```
/// use cw_cli::wrap;
///
/// let text = "a value long enough to need two lines";
/// assert_eq!(
///     wrap(text, Some(30), 7),
///     "a value long enough to\n       need two lines"
/// );
/// assert_eq!(wrap(text, None, 7), text);
/// ```
#[must_use]
pub fn wrap(text: &str, width: Option<usize>, indent: usize) -> String {
    let Some(width) = width else {
        return text.to_owned();
    };
    let room = width.saturating_sub(indent);
    if room < MIN_ROOM {
        return text.to_owned();
    }
    let mut lines = Lines {
        out: String::with_capacity(text.len() + text.len() / 8),
        pad: " ".repeat(indent),
        room,
        used: 0,
    };
    for (number, line) in text.split('\n').enumerate() {
        if number > 0 {
            lines.next_line();
        }
        lines.push_line(line);
    }
    lines.out
}

/// Whether a line may break at `c`: a space or a tab. A no-break space does
/// not count, and neither does any other character.
fn breaks_at(character: char) -> bool {
    character == ' ' || character == '\t'
}

/// `line` as pairs of a whitespace run and the word after it. A line that
/// ends in whitespace ends in a pair with an empty word.
fn tokens(line: &str) -> Vec<(&str, &str)> {
    let mut pairs = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let word_start = rest
            .find(|character| !breaks_at(character))
            .unwrap_or(rest.len());
        let after = &rest[word_start..];
        let word_len = after.find(breaks_at).unwrap_or(after.len());
        pairs.push((&rest[..word_start], &after[..word_len]));
        rest = &after[word_len..];
    }
    pairs
}

/// The display columns `text` takes as the sink writes it.
fn str_width(text: &str) -> usize {
    units(text).map(unit_width).sum()
}

/// `text` as units that are never split: a character with the zero-width
/// characters after it, and after a zero-width joiner the character it joins.
fn units(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let mut chars = rest.char_indices();
        let (_, first) = chars.next()?;
        let mut end = first.len_utf8();
        let mut joined = false;
        for (at, character) in chars {
            let joins = joined && !is_escaped(character);
            if !joins && !is_zero_width(character) {
                break;
            }
            joined = character == ZWJ;
            end = at + character.len_utf8();
        }
        let (unit, tail) = rest.split_at(end);
        rest = tail;
        Some(unit)
    })
}

/// Whether `c` continues the character before it: not written as an escape,
/// and no columns of its own.
fn is_zero_width(character: char) -> bool {
    !is_escaped(character) && character.width() == Some(0)
}

/// The display columns of one unit from [`units`]: the unit as a whole, so
/// an emoji presentation selector widens the character before it. A unit
/// that starts with an escaped character is that escape and then whatever
/// follows it, a zero-width joiner and the character it joins for instance.
fn unit_width(unit: &str) -> usize {
    let mut chars = unit.chars();
    match (chars.next(), chars.next()) {
        (Some(character), None) => char_width(character),
        (Some(character), Some(_)) if is_escaped(character) => {
            char_width(character) + unit[character.len_utf8()..].width()
        }
        _ => unit.width(),
    }
}

/// The display columns `c` takes as the sink writes it: an escaped character
/// as its escape, a tab as the one space it is written as.
fn char_width(character: char) -> usize {
    if character == '\t' {
        1
    } else if is_escaped(character) {
        let mut buf = [0; 4];
        escape(character.encode_utf8(&mut buf)).len()
    } else {
        character.width().unwrap_or(0)
    }
}
