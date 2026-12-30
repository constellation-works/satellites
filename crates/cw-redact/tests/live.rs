//! Public one-shot and streaming live-value and overlap contract.

mod support;

use cw_redact::{Eligibility, Error, Marker, Redactor, Rule, secret_name};
use proptest::prelude::*;

#[test]
fn aliases_and_transitive_overlaps_are_order_independent() {
    for reverse in [false, true] {
        let mut pairs = [
            ("alpha", "ABCDEF"),
            ("beta", "DEFGHI"),
            ("gamma", "GHIJKL"),
            ("zeta", "ABCDEF"),
        ];
        if reverse {
            pairs.reverse();
        }
        let mut builder = Redactor::builder();
        for (label, value) in pairs {
            builder = builder.value(label, value);
        }
        let filter = builder.build().unwrap();
        assert_eq!(filter.max_live_value_len(), 18);
        let hits = filter.scan("éABCDEFGHIJKL!");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].span, 2..14);
        assert_eq!(hits[0].id, "alpha");
        assert_eq!(filter.text("éABCDEFGHIJKL!"), "é[REDACTED:alpha]!");
        let duplicate = filter.with_values([("aardvark", "QUJDREVG")]).unwrap();
        assert_eq!(duplicate.scan("QUJDREVG")[0].id, "aardvark");
        assert_eq!(filter.scan("QUJDREVG")[0].id, "alpha");
    }
}

#[test]
fn decoded_and_raw_matches_keep_the_furthest_end_and_original_winner() {
    let filter = Redactor::builder()
        .value("decoded", "abc")
        .value("earlier_end", "ab%")
        .value("bridge", "63de")
        .value("tail", "def")
        .value("adjacent", "XY")
        .build()
        .unwrap();
    let input = "éab%63defXY!";
    let hits = filter.scan(input);
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].span, 2..10);
    assert_eq!(hits[0].id, "decoded");
    assert_eq!(hits[1].span, 10..12);
    assert_eq!(hits[1].id, "adjacent");
    assert_eq!(
        filter.text(input),
        "é[REDACTED:decoded][REDACTED:adjacent]!"
    );
    assert_eq!(filter.scan("ab%63")[0].span, 0..5);
}

#[test]
fn dense_overlap_is_one_union_but_adjacent_matches_stay_separate() {
    let filter = Redactor::builder()
        .value("short", "aa")
        .value("long", "aaa")
        .build()
        .unwrap();
    assert_eq!(filter.text("aaaa"), "[REDACTED:long]");
    let next = filter.with_values([("next", "bbb")]).unwrap();
    assert_eq!(next.scan("aabbb").len(), 2);
}

#[test]
fn named_value_eligibility_uses_trimmed_characters_and_the_combined_exclusions() {
    let rows = [
        ("aé", false, false),
        ("éé", false, false),
        ("abé", false, false),
        ("🔑", false, false),
        ("日本語", false, false),
        ("éééé", true, false),
        ("αβγδεζη", true, false),
        ("éééééééé", true, true),
        ("  abcdef  ", true, false),
        ("  user  ", false, false),
        ("12345678", false, false),
        ("123456789012", true, true),
        ("fixture-value", true, true),
        ("-fixturevalue", true, true),
        ("fixturevalue", true, true),
    ];
    let words = concat!(
        "user true false none null root main test prod local auto authentication ",
        "authorization credential credentials definitely development example ",
        "password passwords placeholder production secret secrets token"
    );
    for min_chars in [4, 8] {
        let values = rows
            .iter()
            .map(|(value, _, _)| ("named", value.to_string()))
            .chain(
                words
                    .split_whitespace()
                    .map(|word| ("word", word.to_uppercase())),
            );
        let filter = Redactor::builder()
            .named_values(values, Eligibility { min_chars })
            .build()
            .unwrap();
        for (raw, low, normal) in rows {
            let input = format!("my_{raw}_id");
            let expected = if min_chars == 4 { low } else { normal };
            assert_eq!(filter.text(&input) != input, expected, "{raw}");
        }
        assert_eq!(filter.text("abcdef"), "abcdef");
        for word in words.split_whitespace() {
            assert_eq!(filter.text(&word.to_uppercase()), word.to_uppercase());
        }
        assert_eq!(
            filter.text("a\u{301}fixturevalue"),
            "a\u{301}[REDACTED:named]"
        );
        assert_eq!(
            filter.text("?t=fixture-value&x=1"),
            "?t=[REDACTED:named]&x=1"
        );
    }
    let explicit = Redactor::builder()
        .value("known", "éé")
        .value("known", "password")
        .build()
        .unwrap();
    assert_eq!(
        explicit.text("éé password"),
        "[REDACTED:known] [REDACTED:known]"
    );
}

#[test]
fn session_metadata_is_a_caller_policy() {
    assert!(!secret_name("demo_session_id", &["DEMO_SESSION_ID"]));
    assert!(secret_name("demo_session_key", &["DEMO_SESSION_KEY"]));
    for name in ["GIT_AUTHOR_EMAIL", "authors", "authored", "feature"] {
        assert!(!secret_name(name, &[]));
    }
    for name in [
        "oauth",
        "authorization",
        "db_passwd",
        "private_key",
        "feature_token",
    ] {
        assert!(secret_name(name, &[]));
    }
}

#[test]
fn escaped_forms_and_invalid_bytes_preserve_original_neighbors() {
    let value = "pretend\n\"\\+/\0=";
    let filter = Redactor::builder().value("fixture", value).build().unwrap();
    for escaped in [
        r#"pretend\n\"\\+/\u0000="#,
        r#"pretend\n\"\\+/\0="#,
        "pretend%0A%22%5C%2B%2F%00%3D",
        "pretend%0a%22%5c%2b%2f%00%3d",
    ] {
        let form = escaped;
        assert_eq!(filter.text(form), "[REDACTED:fixture]");
    }
    let data = [&[0xff][..], value.as_bytes(), &[0x80]].concat();
    assert_eq!(filter.bytes(&data), b"\xff[REDACTED:fixture]\x80");
    assert!(!format!("{filter:?}").contains("pretend"));
}

#[test]
fn marker_must_survive_context_rescans_and_later_additions() {
    for marker in [
        Marker::new(|_, _| "plain".into()),
        Marker::new(|_, len| format!("[len={len}]")),
    ] {
        assert_eq!(
            Redactor::builder().marker(marker).build().unwrap_err(),
            Error::Marker
        );
    }
    let filter = Redactor::builder()
        .marker(Marker::new(|label, _| {
            if label == "late" {
                "plain".into()
            } else {
                "***".into()
            }
        }))
        .build()
        .unwrap();
    assert_eq!(
        filter.with_values([("late", "new-fixture")]).unwrap_err(),
        Error::Marker
    );
    assert_eq!(
        filter.with_values([("empty", "")]).unwrap_err(),
        Error::EmptyValue
    );
    let duplicate = Rule::new("one", "test", "SYNTHETIC", 0);
    assert_eq!(
        Redactor::builder()
            .rule(duplicate.clone())
            .rule(duplicate)
            .build()
            .unwrap_err(),
        Error::DuplicateRule
    );
}

// Reference encoding by bit position, independent of the matcher's rolling buffer.
fn encoded(bytes: &[u8], url: bool) -> String {
    let alphabet = if url {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let bits = bytes
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |bit| (byte >> bit) & 1))
        .collect::<Vec<_>>();
    bits.chunks(6)
        .map(|group| {
            let index = group
                .iter()
                .fold(0usize, |sum, bit| sum * 2 + usize::from(*bit))
                << (6 - group.len());
            char::from(alphabet[index])
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24,
        failure_persistence: None,..ProptestConfig::default() })]
    #[test]
    fn generated_forms_cover_surroundings(
        secret in "demo[-_A-Za-z0-9+/]{5,23}",
        left in any::<[u8;2]>(), right in proptest::collection::vec(any::<u8>(), 0..=2)) {
        let filter=Redactor::builder().value("test",&secret).build().unwrap();
        for prefix in 0..3 {
            let bytes=[&left[..prefix],secret.as_bytes(),right.as_slice()].concat();
            for url in [false,true] {
                let input=encoded(&bytes,url);
                support::every_split(&filter, &input, true).unwrap();
                let span=prefix*8/6..((prefix+secret.len())*8).div_ceil(6);
                prop_assert!(span.len() <= filter.max_live_value_len());
                let found=filter.scan(&input);
                prop_assert!(found.iter()
                    .any(|hit|hit.span.start<=span.start && hit.span.end>=span.end));
                let output=filter.text(&input);
                prop_assert_eq!(filter.text(&output),output);
                if right.is_empty() {
                    let padded = format!("{input}{}", "=".repeat((4 - input.len()%4)%4));
                    support::every_split(&filter, &padded, true).unwrap();
                    prop_assert!(filter.scan(&padded).iter().any(|hit|
                        hit.span.start<=span.start && hit.span.end>=span.end));
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24,
        failure_persistence: None,..ProptestConfig::default() })]
    #[test]
    fn all_text_forms_and_overlapping_rules_are_order_independent(
        name in "[a-z]{5,13}", serial in 1000u16..9999,
        left in "[a-z_]{0,6}", right in "[A-Z_]{0,6}") {
        let value = format!("demo{name}\n\"\\+/\0=");
        let first = Rule::new("one", "first", &format!("DEMO{serial}"), 0);
        let second = Rule::new("two", "second", &format!("DEMO{serial}"), 0);
        let forward = Redactor::builder().rule(first.clone()).rule(second.clone())
            .value("alpha", &value).value("beta", &value).build().unwrap();
        let reverse = Redactor::builder().rule(second).rule(first)
            .value("beta", &value).value("alpha", &value).build().unwrap();
        let token = format!("DEMO{serial}");
        prop_assert_eq!(forward.text(&token), "[REDACTED:first]");
        for form in [
            value.clone(),
            format!(r#"demo{name}\n\"\\+/\u0000="#),
            format!(r#"demo{name}\n\"\\+/\0="#),
            format!("demo{name}%0A%22%5C%2B%2F%00%3D"),
            format!("demo{name}%0a%22%5c%2b%2f%00%3d"),
        ] {
            support::every_split(&forward, &format!("{left}{form}{right}"), true).unwrap();
            let input = format!("{left}{form}{right} {token} api_key=[REDACTED:alpha]");
            let expected = format!(
                "{left}[REDACTED:alpha]{right} [REDACTED:first] api_key=[REDACTED:alpha]"
            );
            prop_assert_eq!(forward.scan(&input), reverse.scan(&input));
            prop_assert_eq!(forward.text(&input), expected.as_str());
            prop_assert_eq!(reverse.text(&input), expected.as_str());
            prop_assert_eq!(forward.text(&expected), expected);
        }
    }
}

#[test]
fn a_shared_keyword_keeps_both_the_live_and_shape_roles() {
    let base = Redactor::builder().build().unwrap();
    assert_eq!(base.max_live_value_len(), 0);
    let filter = base.with_values([("prefix", "sk-")]).unwrap();
    let text = format!("sk-{}", "A".repeat(25));
    assert_eq!(filter.text(&text), "[REDACTED:prefix]");
    assert_eq!(filter.scan(&text)[0].span, 0..text.len());
}

#[test]
fn longest_live_form_includes_shared_base64_symbols() {
    for (value, b64_longest, pct_longest) in [("ABC", 5, 9), ("ABCDEF", 9, 18)] {
        let filter = Redactor::builder().value("sample", value).build().unwrap();
        for prefix in ["x", "yz"] {
            let text = encoded(format!("{prefix}{value}!").as_bytes(), false);
            let start = prefix.len() * 8 / 6;
            let hits = filter.scan(&text);
            assert_eq!(hits[0].span, start..start + b64_longest);
            assert_eq!(filter.max_live_value_len(), pct_longest);
        }
        let all_percent: String = value.bytes().map(|byte| format!("%{byte:02X}")).collect();
        assert_eq!(filter.scan(&all_percent)[0].span, 0..pct_longest);
    }
}

#[test]
fn equivalent_percent_encodings_match_with_exact_spans_and_preserve_prose() {
    let value = "demo.v1-a_b~+/=";
    let filter = Redactor::builder().value("fixture", value).build().unwrap();
    let variants = [
        "demo.v1-a_b~%2B%2F%3D",
        "demo.v1-a_b~%2b%2f%3d",
        "demo.v1-a_b~%2b%2F%3d",
        "demo%2ev1-a_b~%2B%2f%3D",
        "demo%2Ev1%2Da%5Fb%7E%2b%2F%3d",
        "%64%65%6d%6F%2e%76%31%2D%61%5f%62%7e%2B%2f%3D",
    ];
    for encoded in variants {
        let input = format!("é?k={encoded}&ok=50%");
        let start = "é?k=".len();
        let end = start + encoded.len();
        let hits = filter.scan(&input);
        assert_eq!(hits.len(), 1, "{encoded}");
        assert_eq!(hits[0].span, start..end, "{encoded}");
        assert_eq!(hits[0].id, "fixture", "{encoded}");
        assert_eq!(filter.text(&input), "é?k=[REDACTED:fixture]&ok=50%");
        support::every_split(&filter, &input, false).unwrap();
        support::every_split(&filter, &input, true).unwrap();
    }

    let raw_bytes = [&[0xff][..], b"k=demo%2ev1-a_b~%2b%2F%3d!", &[0x80]].concat();
    assert_eq!(filter.bytes(&raw_bytes), b"\xffk=[REDACTED:fixture]!\x80");

    // Ordinary percent-like prose and non-equivalent sequences stay untouched.
    let prose = concat!(
        "50% off, 100% done, %, %2, %ZZ, %2g, ",
        "demo%20v1-a_b~%2b%2f%3d, demo.v1-a_b~%252b%2f%3d"
    );
    assert_eq!(filter.text(prose), prose);
    assert!(filter.scan(prose).is_empty());
    support::every_split(&filter, prose, true).unwrap();

    // Literal '%' encodes once as %25, never double-encoded as %2525.
    let pct_filter = Redactor::builder().value("pct", "a%b").build().unwrap();
    assert_eq!(pct_filter.text("a%b"), "[REDACTED:pct]");
    assert_eq!(pct_filter.text("a%25b"), "[REDACTED:pct]");
    assert_eq!(pct_filter.text("%61%25%62"), "[REDACTED:pct]");
    assert_eq!(pct_filter.text("a%2525b"), "a%2525b");
    support::every_split(&pct_filter, "x%61%25%62y", true).unwrap();

    // Multibyte UTF-8 bytes match mixed-case percent-encoded octets.
    let utf8_filter = Redactor::builder().value("uni", "aé").build().unwrap();
    assert_eq!(utf8_filter.scan("x%61%c3%A9y")[0].span, 1..10);
    assert_eq!(utf8_filter.text("x%61%C3%a9y"), "x[REDACTED:uni]y");
    support::every_split(&utf8_filter, "x%61%c3%A9y", true).unwrap();

    // Overlapping percent-encoded values merge across exact byte coordinates.
    let overlap_pairs = [("alpha", "a.b/c"), ("beta", "/c-d")];
    for reverse in [false, true] {
        let mut pairs = overlap_pairs;
        if reverse {
            pairs.reverse();
        }
        let mut builder = Redactor::builder();
        for (name, secret) in pairs {
            builder = builder.value(name, secret);
        }
        let merged = builder.build().unwrap();
        let input = "z=a%2eb%2Fc%2d%64!";
        let hits = merged.scan(input);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].span, 2..17);
        assert_eq!(hits[0].id, "alpha");
        assert_eq!(merged.text(input), "z=[REDACTED:alpha]!");
        support::every_split(&merged, input, true).unwrap();
    }

    // Equal decoded span tie-breaks by bytewise smallest name independent of order.
    let tie_pairs = [("alpha", "a.b"), ("beta", "a%2eb")];
    for reverse in [false, true] {
        let mut pairs = tie_pairs;
        if reverse {
            pairs.reverse();
        }
        let mut builder = Redactor::builder();
        for (name, secret) in pairs {
            builder = builder.value(name, secret);
        }
        let tied = builder.build().unwrap();
        let hits = tied.scan("a%2eb");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].span, 0..5);
        assert_eq!(hits[0].id, "alpha");
        assert_eq!(tied.text("a%2eb"), "[REDACTED:alpha]");
        support::every_split(&tied, "a%2eb", true).unwrap();
    }

    // Streaming releases unrelated percent-like prose on flush and refuses
    // an open percent match that exceeds max_pending_bytes transactionally.
    let bounded = Redactor::builder()
        .value("fixture", "a.b")
        .max_pending_bytes(3)
        .build()
        .unwrap();
    let mut stream = bounded.stream();
    assert_eq!(stream.push("50% off ").unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "50% off ");
    assert_eq!(stream.push("a%2").unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "");
    assert_eq!(stream.push("e"), Err(Error::PendingLimit { limit: 3 }));
    let mut tail = stream.push("eb!").unwrap();
    tail += &stream.finish().unwrap();
    assert_eq!(tail, "[REDACTED:fixture]!");

    // Percent holdback keeps "%6" (high nibble of 'a' = 0x61) but does not keep
    // "%9" (no value byte starts with 0x9_); only '9' waits for shifted base64.
    let mut stream = bounded.stream();
    assert_eq!(stream.push("ok%9").unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "ok%");
    assert_eq!(stream.finish().unwrap(), "9");
    let mut stream = bounded.stream();
    assert_eq!(stream.push("ok%6").unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "ok");
    assert_eq!(stream.finish().unwrap(), "%6");
}

#[test]
fn public_names_are_required_even_with_a_constant_marker() {
    assert!(
        Redactor::builder()
            .value("", "example-value")
            .marker(Marker::new(|_, _| "***".into()))
            .build()
            .is_err()
    );
    let filter = Redactor::builder()
        .value("fixture", "example-value")
        .rule(Rule::new("example-rule", "custom", "DEMO", 0))
        .build()
        .unwrap();
    let debug = format!("{filter:?}");
    assert!(debug.contains("fixture") && debug.contains("example-rule"));
    assert!(!debug.contains("example-value"));
}

#[test]
fn percent_tokens_allow_literal_digits_and_literal_triples() {
    let filter = Redactor::builder()
        .value("first", "61tail")
        .value("second", "1tail")
        .value("literal", "x%61tail")
        .value("other", "aZ")
        .value("upper", "AZ")
        .build()
        .unwrap();
    for (input, expected) in [
        ("é%61%74ail!", "é%[REDACTED:first]!"),
        ("é%31%74ail!", "é[REDACTED:second]!"),
        ("é%41%74ail!", "é%4[REDACTED:second]!"),
        ("x%61%74ail!", "x%[REDACTED:first]!"),
        ("x%2561%74ail!", "[REDACTED:literal]!"),
        ("%61Z", "[REDACTED:other]"),
    ] {
        assert_eq!(filter.text(input), expected);
        support::every_split(&filter, input, true).unwrap();
    }
}

#[test]
fn percent_single_value_boundaries_survive_every_split() {
    // Keep each dictionary independent. Other values can extend the
    // stream's holdback and conceal a missing prefix.
    for (value, text, start, expected) in [
        ("1 /2", "%61%20/2", 2, "%6[REDACTED:sample]"),
        ("a.é", "%61.é", 0, "[REDACTED:sample]"),
        ("a.é1", "%61.é1", 0, "[REDACTED:sample]"),
        ("F%2A%A", "F%2A%A", 0, "[REDACTED:sample]"),
    ] {
        let filter = Redactor::builder().value("sample", value).build().unwrap();
        let hits = filter.scan(text);
        assert_eq!(hits.len(), 1, "{value}");
        assert_eq!(hits[0].span, start..text.len(), "{value}");
        assert_eq!(filter.text(text), expected, "{value}");
        support::every_split(&filter, text, true).unwrap();
    }
}

#[test]
fn percent_short_refusal_preserves_the_first_token_for_retry() {
    let filter = Redactor::builder()
        .value("sample", "aaaaaa")
        .max_pending_bytes(5)
        .build()
        .unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push("a%61a").unwrap(), "");
    // This short push crosses the token window inside an open overlap.
    assert_eq!(stream.push("aaaa"), Err(Error::PendingLimit { limit: 5 }));
    let mut text = stream.push("aaa!").unwrap();
    text += &stream.finish().unwrap();
    assert_eq!(text, filter.text("a%61aaaa!"));
    assert_eq!(text, "[REDACTED:sample]!");
}

#[test]
fn percent_pending_limit_can_apply_without_a_match() {
    let filter = Redactor::builder()
        .value("sample", "abjc")
        .max_pending_bytes(8)
        .build()
        .unwrap();
    let input = "%6A%6A%6A";
    assert!(filter.scan(input).is_empty());
    let mut stream = filter.stream();
    assert_eq!(stream.push(input), Err(Error::PendingLimit { limit: 8 }));
    let mut text = stream.push(&format!("{input}!")).unwrap();
    text += &stream.finish().unwrap();
    assert_eq!(text, format!("{input}!"));
}

#[test]
fn percent_stream_can_retry_after_a_chunk_replaces_the_whole_window() {
    let filter = Redactor::builder()
        .value("sample", "abc")
        .max_pending_bytes(3)
        .build()
        .unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push("a%6").unwrap(), "");
    assert_eq!(
        stream.push("2c unrelated line\n%61%62"),
        Err(Error::PendingLimit { limit: 3 })
    );
    let mut text = stream.push("2c!").unwrap();
    text += &stream.finish().unwrap();
    assert_eq!(text, "[REDACTED:sample]!");
}

#[test]
fn a_literal_escape_and_an_encoded_slash_are_distinct() {
    let filter = Redactor::builder()
        .value("literal", "a%2Fb")
        .build()
        .unwrap();
    for (text, expected) in [
        ("a%2Fb", "[REDACTED:literal]"),
        ("%61%252Fb", "[REDACTED:literal]"),
        ("%61%2Fb", "%61%2Fb"),
    ] {
        assert_eq!(filter.text(text), expected);
        support::every_split(&filter, text, true).unwrap();
    }
}

#[test]
fn percent_registering_both_readings_covers_partially_escaped_text() {
    let original = Redactor::builder()
        .value("sample", "a%2Fb c")
        .build()
        .unwrap();
    let mixed = "a%2Fb%20c";
    assert_eq!(original.text(mixed), mixed);
    let both = original.with_values([("sample", "a/b c")]).unwrap();
    for input in ["a%2Fb c", "a%252Fb%20c", mixed] {
        assert_eq!(both.text(input), "[REDACTED:sample]");
        support::every_split(&both, input, true).unwrap();
    }
}

// Independent reference. Try every original start, reading either the entire
// literal or a single decoding. No shared automaton or token history.
fn reference_end(text: &[u8], value: &[u8]) -> Option<usize> {
    let mut at = 0;
    for &want in value {
        let mut byte = *text.get(at)?;
        at += 1;
        if byte == b'%'
            && let Some(digits) = text.get(at..at + 2)
            && digits.iter().all(u8::is_ascii_hexdigit)
        {
            byte = u8::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok()?;
            at += 2;
        }
        if byte != want {
            return None;
        }
    }
    Some(at)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48,
        failure_persistence: None, ..ProptestConfig::default() })]
    #[test]
    fn percent_reference_at_every_split(
        tail in "[a16F%.g/]{5,8}", choices in any::<[u8; 12]>(), leading in 0..4usize,
    ) {
        let value = format!("{}{tail}", ["61", "1", "a%2F", "g"][leading]);
        let filter = Redactor::builder().value("sample", &value).build().unwrap();
        let mut input = String::from("é%61");
        for (byte, choice) in value.bytes().zip(choices) {
            match choice % 3 {
                0 => input.push(char::from(byte)),
                1 => input.push_str(&format!("%{byte:02x}")),
                _ => input.push_str(&format!("%{byte:02X}")),
            }
        }
        input.push_str(&format!("!%61{tail}%6"));
        let mut spans = Vec::<std::ops::Range<usize>>::new();
        for start in 0..input.len() {
            let text = &input.as_bytes()[start..];
            let raw = text.starts_with(value.as_bytes()).then_some(value.len());
            if let Some(width) = raw.max(reference_end(text, value.as_bytes())) {
                if let Some(last) = spans.last_mut().filter(|span| start < span.end) {
                    last.end = last.end.max(start + width);
                } else {
                    spans.push(start..start + width);
                }
            }
        }
        let observed: Vec<_> = filter.scan(&input).into_iter().map(|hit| hit.span).collect();
        prop_assert_eq!(observed, spans);
        support::every_split(&filter, &input, true).unwrap();
    }
}
