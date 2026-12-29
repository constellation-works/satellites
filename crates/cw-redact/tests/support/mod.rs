//! Compare streaming and one-shot results at each UTF-8 boundary.

use cw_redact::{Error, Redactor};

pub fn every_split(redactor: &Redactor, text: &str, interactive: bool) -> Result<(), Error> {
    let expected = redactor.text(text);
    for split in (0..=text.len()).filter(|&index| text.is_char_boundary(index)) {
        let mut stream = redactor.stream();
        let mut out = stream.push(&text[..split])?;
        if interactive {
            out += &stream.flush()?;
        }
        out += &stream.push(&text[split..])?;
        out += &stream.finish()?;
        assert_eq!(out, expected, "split at {split}");
    }
    Ok(())
}
