//! Canonical text forms and the base64 bits shared with adjacent bytes.

use std::ops::Range;

use crate::Error;

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Clone, Copy, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) struct Edges {
    left: Option<(u8, u8)>,
    right: Option<(u8, u8)>,
    url: bool,
}

impl Edges {
    // Partial sextets belong to the match even though the index stores
    // only the fully determined interior.
    pub(crate) fn span_len(self, interior: usize) -> usize {
        interior + usize::from(self.left.is_some()) + usize::from(self.right.is_some())
    }

    pub(crate) fn needs_right(self) -> bool {
        self.right.is_some()
    }

    // Bound the length of a proper prefix ending in each possible byte.
    // Include mixed leading sextets and exclude the form's final symbol.
    pub(crate) fn prefixes(self, interior: &[u8], lengths: &mut [usize; 256]) {
        if self.left.is_some() {
            for &byte in if self.url { URL } else { STANDARD } {
                lengths[usize::from(byte)] = lengths[usize::from(byte)].max(1);
            }
        }
        let width = self.span_len(interior.len());
        for (index, &byte) in interior.iter().enumerate() {
            let length = index + 1 + usize::from(self.left.is_some());
            if length < width {
                let slot = &mut lengths[usize::from(byte)];
                *slot = (*slot).max(length);
            }
        }
    }

    pub(crate) fn span(self, input: &[u8], mut span: Range<usize>) -> Option<Range<usize>> {
        let alphabet = if self.url { URL } else { STANDARD };
        let matches = |byte: u8, (mask, required): (u8, u8)| {
            alphabet
                .iter()
                .position(|&symbol| symbol == byte)
                .is_some_and(|index| (index & usize::from(mask)) == usize::from(required))
        };
        if let Some(left) = self.left {
            span.start = span.start.checked_sub(1)?;
            if !matches(input[span.start], left) {
                return None;
            }
        }
        if let Some(right) = self.right {
            if !matches(*input.get(span.end)?, right) {
                return None;
            }
            span.end += 1;
        }
        Some(span)
    }
}

pub(crate) fn visit(value: &str, mut add: impl FnMut(String, Edges)) -> Result<(), Error> {
    add(value.to_owned(), Edges::default());
    for quoted in [
        serde_json::to_string(value).map_err(|_| Error::Matcher)?,
        format!("{value:?}"),
    ] {
        add(quoted[1..quoted.len() - 1].to_owned(), Edges::default());
    }
    for hex in [b"0123456789ABCDEF", b"0123456789abcdef"] {
        let mut encoded = String::new();
        for byte in value.bytes() {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                encoded.push(char::from(byte));
            } else {
                encoded.push('%');
                encoded.push(char::from(hex[usize::from(byte >> 4)]));
                encoded.push(char::from(hex[usize::from(byte & 15)]));
            }
        }
        add(encoded, Edges::default());
    }
    for url in [false, true] {
        for offset in [0, 2, 4] {
            base64(value.as_bytes(), offset, url, &mut add);
        }
    }
    Ok(())
}

// Index only sextets entirely supplied by the value. Check the mixed
// sextets separately so neither adjoining byte needs to be guessed.
fn base64(bytes: &[u8], offset: u8, url: bool, add: &mut impl FnMut(String, Edges)) {
    let alphabet = if url { URL } else { STANDARD };
    let mut encoded = String::new();
    let mut bits = offset;
    let mut buffer = 0u16;
    let mut edges = Edges {
        url,
        ..Edges::default()
    };
    for (index, &byte) in bytes.iter().enumerate() {
        buffer = (buffer << 8) | u16::from(byte);
        bits += 8;
        while bits >= 6 {
            bits -= 6;
            let group = ((buffer >> bits) & 63) as u8;
            if offset != 0 && index == 0 && edges.left.is_none() {
                edges.left = Some((63 >> offset, group));
            } else {
                encoded.push(char::from(alphabet[usize::from(group)]));
            }
        }
    }
    if bits != 0 {
        let shift = 6 - bits;
        let group = ((buffer << shift) & 63) as u8;
        edges.right = Some(((63 << shift) & 63, group));
        if offset == 0 {
            let mut standalone = encoded.clone();
            standalone.push(char::from(alphabet[usize::from(group)]));
            while !standalone.len().is_multiple_of(4) {
                standalone.push('=');
            }
            add(standalone, Edges::default());
        }
    }
    if encoded.is_empty() {
        // A single byte straddling two sextets has no complete sextet.
        // Its eight constrained bits leave just sixteen possible pairs.
        if let (Some((mask, left)), Some((suffix, right))) = (edges.left, edges.right) {
            for first in 0u8..64 {
                if first & mask != left {
                    continue;
                }
                for last in 0u8..64 {
                    if last & suffix == right {
                        let pair = [alphabet[usize::from(first)], alphabet[usize::from(last)]];
                        add(pair.into_iter().map(char::from).collect(), Edges::default());
                    }
                }
            }
        }
    } else {
        add(encoded, edges);
    }
}
