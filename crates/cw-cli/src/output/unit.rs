//! The units of text that a table's cut and [`super::wrap()`] never split.
//!
//! A unit is a character and what draws on it: the zero-width characters
//! after it, and the character a zero-width joiner joins to it. Its width is
//! that of the unit as a whole, so a heart plus U+FE0F is two columns. It is
//! less than a full grapheme cluster: a skin tone, the two halves of a flag
//! and the parts of a few scripts' ligatures are units of their own.

use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::escape::{escape, is_escaped};

const ZWJ: char = '\u{200d}';

/// `text` as units that are never split: a character with the zero-width
/// characters after it, and after a zero-width joiner the character it joins.
pub(super) fn units(text: &str) -> impl Iterator<Item = &str> {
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
pub(super) fn unit_width(unit: &str) -> usize {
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
