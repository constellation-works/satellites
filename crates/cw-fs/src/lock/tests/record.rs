//! What the holder record parser accepts, by cases and by seeded draws.
//!
//! A failure prints the seed; set `CW_FS_SEED` to draw the same values again.

#![expect(
    clippy::disallowed_methods,
    reason = "record fixture: reads the seed from the environment"
)]

use crate::lock::holder::{decode, encode};

const SEED: u64 = 0x39107;

/// What the drawn text is made of: the record's punctuation, escapes, control
/// characters and characters of two to four bytes.
const PIECES: [&str; 24] = [
    "{", "}", ":", ",", "\"", "\\", "u", "0", "1", "9", "+", "-", "pid", "time", "label", "start",
    "a", " ", "\n", "\u{0}", "\u{1f}", "é", "€", "🦀",
];

/// `SplitMix64`.
struct Draw(u64);

impl Draw {
    fn below(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^= value >> 31;
        usize::try_from(value % u64::try_from(bound).unwrap_or(1)).unwrap_or(0)
    }

    fn text(&mut self, most: usize) -> String {
        (0..self.below(most))
            .map(|_| PIECES[self.below(PIECES.len())])
            .collect()
    }
}

/// The seed, printed as it is drawn: the harness shows that only for a test
/// that fails.
#[expect(
    clippy::print_stderr,
    reason = "a failed run must say how to draw it again"
)]
fn seed() -> Result<u64, std::num::ParseIntError> {
    let seed = std::env::var("CW_FS_SEED").map_or(Ok(SEED), |text| text.parse())?;
    eprintln!("CW_FS_SEED={seed}");
    Ok(seed)
}

#[test]
fn a_record_outside_its_grammar_is_no_record() {
    let good = r#"{"pid":1,"time":"t","label":"a\u0041"}"#;
    assert!(decode(good).is_some_and(|record| record.holder.label == "aA"));
    let zero = r#"{"pid":0,"time":"t","label":"l"}"#;
    assert!(decode(zero).is_some());

    for text in [
        r#"{"pid":1,"pid":2,"time":"t","label":"l"}"#,
        r#"{"pid":1,"time":"t","label":"l","label":"m"}"#,
        r#"{"pid":01,"time":"t","label":"l"}"#,
        r#"{"pid":1,"start":00,"time":"t","label":"l"}"#,
        r#"{"pid":1,"time":"t","label":"\u+041"}"#,
        r#"{"pid":1,"time":"t","label":"\u41"}"#,
        "{\"pid\":1,\"time\":\"t\",\"label\":\"a\u{1b}b\"}",
        "{\"pid\":1,\"time\":\"t\nu\",\"label\":\"l\"}",
    ] {
        assert!(decode(text).is_none(), "{text:?}");
    }
}

#[test]
fn a_written_record_reads_back() -> Result<(), std::num::ParseIntError> {
    let seed = seed()?;
    let mut draw = Draw(seed);

    for round in 0..500 {
        let pid = u32::try_from(draw.below(usize::MAX)).unwrap_or(u32::MAX);
        let start =
            (draw.below(2) == 0).then(|| u64::try_from(draw.below(usize::MAX)).unwrap_or(u64::MAX));
        let time = draw.text(8);
        // Some labels pass the record's bound.
        let label = draw.text(if round % 10 == 0 { 8000 } else { 40 });

        let record = encode(pid, start, &time, &label);

        assert!(
            record.len() <= 4096 && record.ends_with('\n'),
            "seed {seed}"
        );
        let read = decode(record.trim());
        assert!(
            read.is_some_and(|read| read.holder.pid == pid
                && read.start == start
                && read.holder.time == time
                && label.starts_with(&read.holder.label)
                && (record.len() > 4000 || read.holder.label == label)),
            "seed {seed}: {record:?}"
        );
    }
    Ok(())
}

#[test]
fn any_text_is_a_record_or_nothing() -> Result<(), std::num::ParseIntError> {
    let mut draw = Draw(seed()?);
    let written = encode(1, Some(2), "time", "label \"é\" \u{1}");
    let good = written.trim();

    // Nothing here may panic, whatever it returns.
    for cut in 0..good.len() {
        if let Some(head) = good.get(..cut) {
            assert!(decode(head).is_none(), "{head:?}");
        }
    }
    for _ in 0..5000 {
        let _ = decode(&draw.text(60));
        let _ = decode(&format!("{{\"pid\":1,{}", draw.text(30)));
        let _ = decode(&format!("{{\"label\":\"\\u{}", draw.text(6)));
    }
    Ok(())
}
