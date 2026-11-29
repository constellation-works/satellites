//! Text wrapped to a terminal's width, for a detail view.
//!
//! Width is measured in display columns on the escaped form of the text,
//! the form the sink writes, so a control character counts as its visible
//! escape (`\u{1b}` is six columns). The text comes back unescaped: the sink
//! escapes it, through [`super::Sink::emit_text`] or
//! [`super::Sink::emit_text_spans`].

use super::escape::escape;
use unicode_width::UnicodeWidthChar;

/// The least room for text on a line at which [`wrap`] wraps at all.
const MIN_ROOM: usize = 8;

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
    for (n, line) in text.split('\n').enumerate() {
        if n > 0 {
            lines.next_line();
        }
        lines.push_line(line);
    }
    lines.out
}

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
            let space_width = space.chars().map(char_width).sum::<usize>();
            let word_width = word.chars().map(char_width).sum::<usize>();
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
            for c in word.chars() {
                let w = char_width(c);
                if self.used + w > self.room {
                    self.next_line();
                }
                self.out.push(c);
                self.used += w;
            }
        }
    }

    fn push(&mut self, text: &str) {
        self.out
            .extend(text.chars().map(|c| if c == '\t' { ' ' } else { c }));
    }
}

/// Whether a line may break at `c`: a space or a tab. A no-break space does
/// not count, and neither does any other character.
fn breaks_at(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// `line` as pairs of a whitespace run and the word after it. A line that
/// ends in whitespace ends in a pair with an empty word.
fn tokens(line: &str) -> Vec<(&str, &str)> {
    let mut pairs = Vec::new();
    let mut rest = line;
    while !rest.is_empty() {
        let word_start = rest.find(|c| !breaks_at(c)).unwrap_or(rest.len());
        let after = &rest[word_start..];
        let word_len = after.find(breaks_at).unwrap_or(after.len());
        pairs.push((&rest[..word_start], &after[..word_len]));
        rest = &after[word_len..];
    }
    pairs
}

/// The display columns `c` takes as the sink writes it: a control character
/// as its escape, a tab as the one space it is written as.
fn char_width(c: char) -> usize {
    if c == '\t' {
        1
    } else if c.is_control() {
        let mut buf = [0; 4];
        escape(c.encode_utf8(&mut buf)).len()
    } else {
        c.width().unwrap_or(0)
    }
}
