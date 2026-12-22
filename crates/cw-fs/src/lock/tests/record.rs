//! What the holder record parser accepts.

use crate::lock::holder::decode;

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
