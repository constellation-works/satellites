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

use super::unit::{unit_width, units};

/// The least room for text on a line at which [`wrap`] wraps at all.
const MIN_ROOM: usize = 8;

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
            // with no room for it. Trailing whitespace that does not fit
            // ends the line without starting another.
            if word.is_empty() {
                continue;
            }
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
/// - A break inside a long word can separate what is one character on screen
///   but not one unit here: a skin tone, the two halves of a flag, a few
///   scripts' ligatures. No line gets wider by it.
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
