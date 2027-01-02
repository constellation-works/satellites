//! Compatibility cases use generated or visibly synthetic strings.

mod support;

use cw_redact::{Error, Group, Marker, Redactor, Rule};

#[test]
fn original_boundaries_and_inner_literals_survive_the_second_pass() {
    let filter = Redactor::builder()
        .value("start", "prefix")
        .value("inner", "foo")
        .build()
        .unwrap();
    let input = format!("prefixsk-ab_foo_{}", "z".repeat(14));
    assert_eq!(filter.text(&input), "[REDACTED:start][REDACTED:inner]");
    for value in ["foosuffix", "abc_foo_end", "suffixfoo"] {
        let input = format!("prefixapi_key={value} after");
        assert_eq!(
            filter.text(&input),
            "[REDACTED:start]api_key=[REDACTED:inner] after"
        );
    }
    assert_eq!(
        filter.text("prefixsk-a_foo_end"),
        "[REDACTED:start]sk-a_[REDACTED:inner]_end"
    );
    assert_eq!(
        filter.text("[REDACTED]sk-[REDACTED]_end"),
        "[REDACTED]sk-[REDACTED]_end"
    );
}

#[test]
fn json_and_assignment_delimiters_preserve_the_rest_of_the_log() {
    let filter = Redactor::builder().build().unwrap();
    for key in [
        "apiKey",
        "API_KEY",
        "serviceApiKey",
        "api-key",
        "my_api_key",
        "HTTPAPIKey",
    ] {
        let empty = format!("{key}=\nnext line");
        assert_eq!(filter.text(&empty), empty);
        for value in ["demo-value", r#""demo\"value""#, r"'demo\'value'"] {
            let sample = format!("prefix {key}={value} after");
            let result = filter.text(&sample);
            assert!(!result.contains("demo"));
            assert!(result.ends_with(" after"));
            assert_eq!(filter.text(&result), result);
        }
    }
    for key in [
        "authorization",
        "x-api-key",
        "api_key",
        "aws_secret_access_key",
        "myApiKey",
    ] {
        let input = format!("{{\"{key}\":\n \"demo\\\"value\",\"safe\":12}}");
        let masked = filter.text(&input);
        let parsed: serde_json::Value = serde_json::from_str(&masked).unwrap();
        assert_eq!(parsed["safe"], 12);
        assert!(!masked.contains("demo"));
        assert_eq!(filter.text(&masked), masked);
    }
    for plain in [
        "capiKey=ordinary",
        "api_keyboard=ordinary",
        "serviceApiKeyboard=ordinary",
        "the api_key setting",
        "task-checkout-projections-and-more",
    ] {
        assert_eq!(filter.text(plain), plain);
    }
}

#[test]
fn provider_shapes_need_an_identifier_boundary() {
    let filter = Redactor::builder().build().unwrap();
    for (head, size) in [
        ("sk-", 20),
        ("AIza", 35),
        ("ghp_", 36),
        ("github_pat_", 22),
        ("ghs_", 36),
        ("gho_", 36),
        ("ghr_", 36),
        ("ghu_", 36),
        ("xoxb-", 10),
        ("xoxp-", 10),
        ("npm_", 36),
        ("AKIA", 16),
        ("ASIA", 16),
        ("glpat-", 20),
    ] {
        let token = format!("{head}{}", "Z".repeat(size));
        assert!(filter.is_credential(&token), "{head}");
        assert_eq!(filter.scan(&token)[0].span, 0..token.len());
        for left in ["task-", "name_", "λ", "a\u{301}"] {
            let plain = format!("{left}{token}");
            assert_eq!(filter.text(&plain), plain);
        }
        let short = &token[..token.len() - 1];
        assert_eq!(filter.text(short), short);
    }
}

#[test]
fn overlapping_rules_order_by_original_location_then_length_then_id() {
    for (first, second, expected) in [
        ("QRS", "QRST", "beta"),
        ("QRS", "QRS", "alpha"),
        ("RST", "QR", "beta"),
    ] {
        for reverse in [false, true] {
            let mut rules = [
                Rule::new("alpha", "A", first, 0),
                Rule::new("beta", "B", second, 0),
            ];
            if reverse {
                rules.reverse();
            }
            let filter = rules
                .into_iter()
                .fold(Redactor::builder(), |builder, rule| builder.rule(rule))
                .build()
                .unwrap();
            let hits = filter.scan("QRST");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].id, expected);
            let live = filter.with_values([("known", "RST")]).unwrap();
            assert_eq!(live.text("QRST"), "[REDACTED:known]");
        }
    }
}

#[test]
fn private_key_blocks_fail_closed_and_ssh_identifiers_are_optional() {
    let filter = Redactor::builder().build().unwrap();
    let start = ["-----BEGIN ", "RSA PRIVATE KEY-----"].concat();
    let end = ["-----END ", "RSA PRIVATE KEY-----"].concat();
    assert_eq!(
        filter.text(&format!("pre {start}\ndemo\n{end} post")),
        "pre [REDACTED:private-key] post"
    );
    assert_eq!(
        filter.text(&format!("pre {start}\ndemo")),
        "pre [REDACTED:private-key]"
    );
    let ssh = Redactor::builder()
        .group(Group::SshIdentifier)
        .build()
        .unwrap();
    for line in [
        "debug1: Connecting to example.invalid port 22.",
        "Authenticating to example.invalid as 'demo'",
        "Authenticated to example.invalid.",
    ] {
        assert_eq!(filter.text(line), line);
        assert!(!ssh.text(line).contains("example.invalid"));
    }
}

#[test]
fn adjoining_private_key_blocks_have_distinct_spans() {
    let filter = Redactor::builder().build().unwrap();
    let first = "-----BEGIN RSA PRIVATE KEY-----\nfirst\n-----END RSA PRIVATE KEY-----";
    let second = "-----BEGIN EC PRIVATE KEY-----\nsecond\n-----END EC PRIVATE KEY-----";
    let marker = "[REDACTED:private-key]";
    for gap in ["", "\n", " BETWEEN "] {
        let input = format!("{first}{gap}{second}");
        let hits = filter.scan(&input);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].span, 0..first.len());
        assert_eq!(hits[1].span, first.len() + gap.len()..input.len());
        assert_eq!(filter.text(&input), format!("{marker}{gap}{marker}"));
        support::every_split(&filter, &input, false).unwrap();
        support::every_split(&filter, &input, true).unwrap();
    }
}

#[test]
fn private_key_on_one_line_preserves_following_text() {
    let filter = Redactor::builder().build().unwrap();
    let input = "-----BEGIN TEST PRIVATE KEY-----ABC-----END TEST PRIVATE KEY----- ordinary";
    assert_eq!(filter.text(input), "[REDACTED:private-key] ordinary");
    support::every_split(&filter, input, true).unwrap();
}

#[test]
fn repeated_masks_preserve_project_marker_formats() {
    for marker in [
        Marker::default(),
        Marker::new(|_, _| "[REDACTED_AUTH]".into()),
        Marker::new(|label, _| format!("[redacted:{label}]")),
        Marker::new(|_, len| "*".repeat(len.min(3))),
    ] {
        let filter = Redactor::builder().marker(marker).build().unwrap();
        for text in [
            "Authorization: Bearer demo",
            "api_key=demo",
            r#"{"api_key":"demo"}"#,
            "https://user:demo@example.invalid/",
            "?KeY=demo&other=text",
        ] {
            let masked = filter.text(text);
            assert!(!masked.contains("demo"));
            assert_eq!(filter.text(&masked), masked);
        }
    }
}

#[cfg(feature = "json")]
#[test]
fn json_walk_preserves_structure_and_masks_only_selected_fields() {
    use cw_redact::Keys;
    use serde_json::json;

    let filter = Redactor::builder()
        .value("live", "synthetic-demo")
        .build()
        .unwrap();
    let input = json!({"nested":[{"serviceApiKey":"shape-free","text":"synthetic-demo","id":7}],
        "capiKey":true,"awsSecretAccessKey":"unknown"});
    let plain = filter.json(&input, Keys::Ignore);
    assert_eq!(plain["nested"][0]["serviceApiKey"], "shape-free");
    let masked = filter.json(&input, Keys::Named);
    assert_eq!(masked["nested"][0]["text"], "[REDACTED:live]");
    assert_eq!(masked["nested"][0]["id"], 7);
    assert_eq!(masked["capiKey"], true);
    assert_eq!(masked["awsSecretAccessKey"], "[REDACTED:credential]");
    assert_eq!(masked, filter.json(&masked, Keys::Named));
}

#[test]
fn a_live_span_cannot_erase_a_delimiter_and_extend_a_shape() {
    for (raw, secret, tail) in [
        ("api_key=foo\nnext_line", "foo\n", "next_line"),
        ("apiKey=foo bar", "foo ", "bar"),
        ("?key=foo]alt=sse", "foo]", "alt=sse"),
        ("?key=foo&alt=sse", "foo&", "alt=sse"),
        (
            "sk-foo\npublic_next_line_1234567890",
            "foo\n",
            "public_next_line_1234567890",
        ),
    ] {
        let filter = Redactor::builder().value("known", secret).build().unwrap();
        assert!(filter.text(raw).ends_with(tail), "{raw:?}");
    }
}

#[test]
fn url_detection_distinguishes_a_whole_address_from_embedded_prose() {
    let filter = Redactor::builder().build().unwrap();
    let url = "https://user:demo@example.invalid/test";
    assert!(filter.is_credential(url));
    assert!(!filter.is_credential(&format!("URL {url}")));
    assert!(!filter.is_credential("https://user:demo@"));
}

#[test]
fn quoted_assignments_keep_delimiters_and_escaped_quotes() {
    let filter = Redactor::builder().build().unwrap();
    for key in ["api_key", "serviceApiKey", "\"api_key\""] {
        for (value, quote) in [
            (r"demo'inner", '"'),
            (r#"demo"inner"#, '\''),
            (r#"demo\"inner"#, '"'),
            (r"demo\'inner", '\''),
            (r"demo\'|inner", '\''),
            (r"demo\\", '"'),
            (r"demo\", '\''),
        ] {
            let input = format!("{key}={quote}{value}{quote} after");
            let masked = filter.text(&input);
            assert!(
                !masked.contains("demo") && !masked.contains("inner"),
                "{masked}"
            );
            assert!(masked.ends_with(" after"), "{masked}");
            assert_eq!(filter.text(&masked), masked);
        }
    }
}

#[test]
fn quoted_assignments_cut_off_by_the_end_of_input_are_masked() {
    let filter = Redactor::builder().build().unwrap();
    for (quote, id) in [('\'', "single-quoted"), ('"', "double-quoted")] {
        for key in ["api_key", "serviceApiKey", "\"api_key\""] {
            for value in [
                "demo-value".to_owned(),
                "demo value, more; text".to_owned(),
                r"demo\".to_owned(),
                r"demo\\".to_owned(),
                format!(r"demo\{quote}inner"),
                format!(r"demo\{quote}inner\"),
                format!(r"demo\{quote}inner|more\"),
                format!(r"demo\{quote}\"),
                r"\".to_owned(),
            ] {
                let input = format!("before {key}={quote}{value}");
                let expected = format!("before {key}={quote}[REDACTED:{id}]");
                assert_eq!(filter.text(&input), expected, "{input}");
                assert_eq!(filter.text(&expected), expected);
            }
        }
    }
}

#[test]
fn complete_quoted_assignments_leave_the_following_text() {
    let filter = Redactor::builder().build().unwrap();
    for (quote, id) in [('\'', "single-quoted"), ('"', "double-quoted")] {
        for tail in [
            " after".to_owned(),
            format!(" after {quote}other"),
            format!(r" after it\{quote}s"),
            ", next=ok".to_owned(),
            "\nnext line".to_owned(),
        ] {
            let input = format!("api_key={quote}demo{quote}{tail}");
            let expected = format!("api_key={quote}[REDACTED:{id}]{quote}{tail}");
            assert_eq!(filter.text(&input), expected, "{input}");
            assert_eq!(filter.text(&expected), expected);
        }
        let empty = format!("api_key={quote}{quote} after");
        assert_eq!(filter.text(&empty), empty);
    }
    // A single-quoted value may end in a literal backslash.
    for tail in [
        "",
        " after",
        r" after it\'s",
        ", next=ok",
        "} after",
        "| next",
        "|| fallback",
        "&& next",
        "; next",
        "> output",
        "< input",
        "\"",
        "})",
    ] {
        let input = format!(r"api_key='demo\'{tail}");
        let expected = format!("api_key='[REDACTED:single-quoted]'{tail}");
        assert_eq!(filter.text(&input), expected, "{input}");
        assert_eq!(filter.text(&expected), expected);
    }
}

/// `\'` can close a value that ends in a backslash or continue it. Text
/// attached to the quote, even through a separator, is taken as the value.
#[test]
fn text_attached_to_an_ambiguous_single_quote_is_masked() {
    let filter = Redactor::builder().build().unwrap();
    for tail in [
        "inner",
        "|inner",
        "||inner",
        ">inner",
        "<inner",
        ";inner",
        ",inner",
        "&inner",
        ")inner",
        "|inner more",
        r"|\inner",
        r"|inner\",
    ] {
        for end in ["", "\n", "\r\n", "\nnext line"] {
            let input = format!(r"before api_key='demo\'{tail}{end}");
            let expected = format!("before api_key='[REDACTED:single-quoted]{end}");
            assert_eq!(filter.text(&input), expected, "{input:?}");
            assert_eq!(filter.text(&expected), expected);
            support::every_split(&filter, &input, false).unwrap();
        }
    }
}

#[test]
fn quoted_assignments_cut_off_by_a_line_ending_are_masked() {
    let filter = Redactor::builder().build().unwrap();
    for (quote, id) in [('\'', "single-quoted"), ('"', "double-quoted")] {
        for value in [
            "demo-value".to_owned(),
            "demo value, more; text".to_owned(),
            r"demo\".to_owned(),
            r"demo\\".to_owned(),
            format!(r"demo\{quote}inner"),
            format!(r"demo\{quote}inner\"),
            r"\".to_owned(),
        ] {
            for end in ["\n", "\r\n"] {
                let tail = format!("{end}next line{end}api_key={quote}other{quote} after{end}");
                let input = format!("before api_key={quote}{value}{tail}");
                let expected = format!(
                    "before api_key={quote}[REDACTED:{id}]{}",
                    tail.replace("other", &format!("[REDACTED:{id}]"))
                );
                assert_eq!(filter.text(&input), expected, "{input:?}");
                assert_eq!(filter.text(&expected), expected);
                support::every_split(&filter, &input, false).unwrap();
            }
        }
        // Nothing follows the opening quote, so there is no value to mask.
        let empty = format!("api_key={quote}\nnext line");
        assert_eq!(filter.text(&empty), empty);
    }
}

#[test]
fn consecutive_quoted_assignments_are_each_masked() {
    let filter = Redactor::builder().build().unwrap();
    let single = "[REDACTED:single-quoted]";
    for (input, expected) in [
        (
            r"run api_key='demo\' x_api_key='other' after",
            format!("run api_key='{single}' x_api_key='{single}' after"),
        ),
        (
            r"api_key='demo\' && export x_api_key='other' after",
            format!("api_key='{single}' && export x_api_key='{single}' after"),
        ),
        (
            r"api_key='demo\';x_api_key='other'",
            format!("api_key='{single}';x_api_key='{single}'"),
        ),
        (
            r"api_key='demo\' x_api_key='more\' y_api_key='other'",
            format!("api_key='{single}' x_api_key='{single}' y_api_key='{single}'"),
        ),
        (
            r#"api_key='demo\' x_api_key="other's" after"#,
            format!(r#"api_key='{single}' x_api_key="[REDACTED:double-quoted]" after"#),
        ),
        // The first value may run up to the second, so both are masked whole.
        (
            r"api_key='demo\'inner x_api_key='other' after",
            format!("api_key='{single}'{single}' after"),
        ),
        // The same quote can close one value and open the next.
        (
            "api_key='demo'x_api_key='y_api_key='other",
            format!("api_key='{single}'x_api_key='{single}'{single}"),
        ),
        // An empty assignment does not show that the first value ended.
        (
            r"api_key='demo\' inner x_api_key='",
            format!("api_key='{single}'"),
        ),
        // The closing quote can stand directly before the next key.
        (
            "api_key='demo'x_api_key='other' after",
            format!("api_key='{single}'x_api_key='{single}' after"),
        ),
        // An escaped quote inside one complete value does not end it.
        (
            r"api_key='demo\' inner' after",
            format!("api_key='{single}' after"),
        ),
    ] {
        assert_eq!(filter.text(input), expected, "{input}");
        assert_eq!(filter.text(&expected), expected);
        support::every_split(&filter, input, false).unwrap();
    }
}

/// A complete value can end in an assignment of its own. The quote after it
/// closes the value, so the text that follows is public.
#[test]
fn a_value_that_ends_in_an_assignment_leaves_the_following_text() {
    let filter = Redactor::builder().build().unwrap();
    for (quote, other, id) in [('\'', '"', "single-quoted"), ('"', '\'', "double-quoted")] {
        for value in [
            "x_api_key=".to_owned(),
            "demo x_api_key: ".to_owned(),
            format!("{other}demo{other} x_api_key="),
            format!("it{other}s x_api_key="),
        ] {
            for tail in [
                String::new(),
                " public".to_owned(),
                format!(" public {quote}tail{quote}"),
                ", next=ok".to_owned(),
                "})".to_owned(),
                " | next".to_owned(),
                format!(" y_api_key={quote}[REDACTED:{id}]{quote} public"),
            ] {
                for end in ["", "\n", "\r\nnext line"] {
                    let input = format!("run api_key={quote}{value}{quote}{tail}{end}");
                    let expected = format!("run api_key={quote}[REDACTED:{id}]{quote}{tail}{end}");
                    assert_eq!(filter.text(&input), expected, "{input:?}");
                    assert_eq!(filter.text(&expected), expected);
                    support::every_split(&filter, &input, false).unwrap();
                }
            }
        }
    }
    let input = r#"{"api_key":"x_api_key=","safe":12}"#;
    let expected = r#"{"api_key":"[REDACTED:double-quoted]","safe":12}"#;
    assert_eq!(filter.text(input), expected);
}

/// The same quote can also open the last value. Any sign of that keeps the text
/// after it masked.
#[test]
fn a_quote_that_can_open_a_value_still_does() {
    let filter = Redactor::builder().build().unwrap();
    for (quote, other) in [('\'', '"'), ('"', '\'')] {
        for input in [
            // Text attached to the quote, directly or after a separator.
            format!("api_key={quote}x_api_key={quote}other{quote} after"),
            format!("api_key={quote}x_api_key={quote};other"),
            format!("api_key={quote}x_api_key={other}{quote}other"),
            // A stray quote before or after, so the value starts with a space.
            format!("{quote}demo api_key={quote} x_api_key={quote} other{quote} after"),
            format!("api_key={quote} x_api_key={quote} other{quote} after"),
            format!("it{quote}s api_key={quote}x_api_key={quote} other"),
            // The outer key can belong to an earlier value.
            format!("api_key={quote}demo{quote}y_api_key={quote}x_api_key={quote} other"),
            // The nested value opens in the other quote style.
            format!("api_key={quote}x_api_key={other}{quote} other"),
            format!("api_key={quote}x_api_key={other}{quote} other{other} after"),
            // An escaped quote can be a stray one.
            format!(r"api_key={quote}x_api_key={quote} other\{quote} after"),
            format!(r"api_key={quote}x_api_key={quote} other\{quote} more{quote} after"),
            format!(r"api_key={quote}it\{quote}s x_api_key={quote} other"),
            // The nested value is not empty.
            format!("api_key={quote}x_api_key={other}demo{quote} other"),
            // The value after the public text is a real one.
            format!("api_key={quote}x_api_key={quote} y_api_key={quote} other{quote} after"),
        ] {
            for end in ["", "\n", "\r\n"] {
                let input = format!("{input}{end}");
                let masked = filter.text(&input);
                assert!(!masked.contains("other"), "{input:?} {masked:?}");
                assert_eq!(filter.text(&masked), masked, "{input:?}");
                support::every_split(&filter, &input, false).unwrap();
            }
        }
    }
}

#[test]
fn a_match_over_the_end_of_a_value_masks_on_to_the_next_end() {
    let filter = Redactor::builder().build().unwrap();
    for (input, expected) in [
        (
            r#"api_key='x_api_key="'"#,
            "api_key='[REDACTED:single-quoted]",
        ),
        (
            r#"api_key="x_api_key='" demo"#,
            "api_key=\"[REDACTED:double-quoted]",
        ),
        (
            r#"api_key='x_api_key="'demo" after"#,
            "api_key='[REDACTED:single-quoted]",
        ),
        (
            r#"api_key='x_api_key="'demo" after' public"#,
            "api_key='[REDACTED:single-quoted]' public",
        ),
        (
            r#"api_key="x_api_key='"demo' after" public"#,
            "api_key=\"[REDACTED:double-quoted]\" public",
        ),
        ("?key=x_api_key=&demo after", "?key=[REDACTED:query] after"),
        (
            r#"aws_secret_access_key="demo value" after"#,
            "aws_secret_access_key=[REDACTED:aws-assignment] after",
        ),
        (
            r#"aws_secret_access_key='"api_key='"& after"#,
            "aws_secret_access_key=[REDACTED:aws-assignment] after",
        ),
    ] {
        for end in ["", "\n", "\r\nnext line"] {
            let input = format!("{input}{end}");
            let expected = format!("{expected}{end}");
            assert_eq!(filter.text(&input), expected, "{input:?}");
            assert_eq!(filter.text(&expected), expected);
            support::every_split(&filter, &input, false).unwrap();
        }
    }
}

#[test]
fn nested_assignments_are_unchanged_by_a_second_pass() {
    let filter = Redactor::builder().build().unwrap();
    let quotes = ["", "'", "\"", r"\'", "\\\""];
    for prefix in ["", "it's ", "Authorization: "] {
        for outer in ["'", "\""] {
            for inner in quotes {
                for value in ["", "demo", " demo"] {
                    for (close, end) in [("", ""), ("", outer), (inner, ""), (inner, outer)] {
                        for tail in ["", " after", "demo", " it's", " \"after\"", ",\"safe\":1}"] {
                            for line in ["", "\n", "\r\nnext"] {
                                let input = format!(
                                    "{prefix}api_key={outer}x_api_key={inner}{value}{close}{end}{tail}{line}"
                                );
                                let masked = filter.text(&input);
                                assert_eq!(filter.text(&masked), masked, "{input:?}");
                                let stream = |text: &str| {
                                    let mut stream = filter.stream();
                                    stream.push(text).unwrap() + &stream.finish().unwrap()
                                };
                                let masked = stream(&input);
                                assert_eq!(stream(&masked), masked, "{input:?}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn header_and_standalone_bearer_differences_are_deliberate() {
    let filter = Redactor::builder()
        .marker(Marker::new(|_, len| "*".repeat(len.min(3))))
        .build()
        .unwrap();
    assert_eq!(filter.text("Bearer authentication"), "Bearer ***");
    assert_eq!(filter.text("authentication"), "authentication");
    assert_eq!(
        filter.text("a bearer of good news"),
        "a bearer ** good news"
    );
    assert_eq!(
        filter.text("Authorization: Bearer a trailing prose"),
        "Authorization: ***"
    );
    assert_eq!(
        filter.text("api_key:\nsynthetic\nnext"),
        "api_key:\n***\nnext"
    );
    assert_eq!(filter.text("X-API-KEY: synthetic"), "X-API-KEY: ***");
    assert_eq!(
        filter.text("AWS_SECRET_ACCESS_KEY=demo after"),
        "AWS_SECRET_ACCESS_KEY=*** after"
    );
    assert_eq!(filter.text(r#"{"api_key":""}"#), r#"{"api_key":""}"#);
}

#[test]
fn ssh_comments_fingerprints_and_optional_project_shapes() {
    let filter = Redactor::builder()
        .group(Group::SshIdentifier)
        .rule(Rule::new("local", "lease", r"\bfixture_[A-Z]{12}\b", 0))
        .build()
        .unwrap();
    let fingerprint = format!("SHA256:{}", "A".repeat(43));
    for input in [
        format!("256 {fingerprint} example.invalid (ED25519)"),
        format!("debug1: Offering public key: example.invalid ED25519 {fingerprint}"),
        format!("ssh-ed25519 {} example.invalid", "Z".repeat(32)),
    ] {
        let masked = filter.text(&input);
        assert!(!masked.contains("example.invalid"));
        assert!(!masked.contains(&fingerprint));
    }
    assert_eq!(
        filter.text(&format!("fixture_{}", "A".repeat(12))),
        "[REDACTED:lease]"
    );
}

#[test]
fn live_values_and_rule_matches_union_in_both_directions() {
    for (value, expected) in [
        ("left TOKEN-demo right", "[REDACTED:known]"),
        ("left TOKEN", "[REDACTED:known] right"),
        ("demo right", "left [REDACTED:known]"),
        ("demo", "left [REDACTED:known] right"),
    ] {
        let filter = Redactor::builder()
            .rule(Rule::new("local", "test", "TOKEN-demo", 0))
            .value("known", value)
            .build()
            .unwrap();
        assert_eq!(filter.text("left TOKEN-demo right"), expected);
    }
}

#[test]
fn credential_urls_respect_the_authority_boundary() {
    let filter = Redactor::builder().build().unwrap();
    for (user, password) in [
        ("reader", "demo@sample"),
        ("reader@team", "demo"),
        ("reader@team", "demo:@one@two"),
    ] {
        for tail in ["", "/repo@v1?a=1@2", "?a=1@2", "#here@there"] {
            let url = format!("https://{user}:{password}@example.invalid{tail}");
            let expected = format!("https://{user}:[REDACTED:url]@example.invalid{tail}");
            assert_eq!(filter.text(&url), expected);
            assert!(filter.is_credential(&url));
            assert_eq!(filter.text(&expected), expected);
        }
    }
    for plain in [
        "https://reader@example.invalid",
        "https://host:8080/path@v1",
    ] {
        assert!(!filter.is_credential(plain));
        assert_eq!(filter.text(plain), plain);
    }
}

#[test]
fn repeated_scheme_words_do_not_hide_the_payload() {
    let filter = Redactor::builder().build().unwrap();
    for prefix in ["Bearer Bearer ", "bEaReR\tBEARER bearer "] {
        let text = format!("{prefix}demo_token_123 after");
        let masked = filter.text(&text);
        assert!(!masked.contains("demo_token_123"));
        assert!(masked.ends_with(" after"));
        assert_eq!(filter.text(&masked), masked);
    }
}

#[test]
fn authorization_in_log_messages_covers_the_scheme_and_payload() {
    let filter = Redactor::builder().build().unwrap();
    for scheme in ["Basic", "Token", "Bearer", "Custom-V2"] {
        let text = format!("log: Authorization: {scheme} demo_token_123==, next=ok");
        let masked = filter.text(&text);
        assert!(!masked.contains("demo_token_123"));
        assert!(masked.ends_with(", next=ok"));
        assert_eq!(filter.text(&masked), masked);
    }
    let text = r#"{"authorization":"Basic demo_token_123","safe":12}"#;
    let masked = filter.text(text);
    assert!(!masked.contains("demo_token_123"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&masked).unwrap()["safe"],
        12
    );
    let plain = "log: not_authorization: Basic example";
    assert_eq!(filter.text(plain), plain);
}

#[test]
fn exposed_right_boundary_keeps_the_original_interior() {
    let filter = Redactor::builder()
        .value("inner", "foo")
        .value("tail", "λsuffix")
        .build()
        .unwrap();
    let token = format!("sk-ab_foo_{}", "z".repeat(14));
    assert_eq!(
        filter.text(&format!("{token}λsuffix")),
        "[REDACTED:inner][REDACTED:tail]"
    );
    assert!(
        filter
            .text(&format!("{token}λordinary"))
            .starts_with("sk-ab_")
    );
}

#[test]
fn extended_mode_rules_may_end_in_a_line_comment() {
    for pattern in [
        r"(?x) \b id= (FIXTURE) \b # explanation",
        "(?x) # heading\n \\b id= (FIXTURE) \\b # explanation",
    ] {
        let filter = Redactor::builder()
            .rule(Rule::new("local", "fixture", pattern, 1))
            .value("known", "prefix")
            .build()
            .unwrap();
        assert_eq!(
            filter.text("id=FIXTURE after"),
            "id=[REDACTED:fixture] after"
        );
        assert_eq!(filter.text("id=FIXTURES"), "id=FIXTURES");
        // The live value hides the boundary until the anchored second pass.
        assert_eq!(
            filter.text("prefixid=FIXTURE after"),
            "[REDACTED:known]id=[REDACTED:fixture] after"
        );
    }
}

#[test]
fn a_caller_rule_that_matches_an_empty_span_still_finishes() {
    let filter = Redactor::builder()
        .rule(Rule::new("edge", "edge", r"(?:TOKEN)?\b", 0))
        .build()
        .unwrap();
    assert_eq!(filter.text("a TOKEN b"), "a [REDACTED:edge] b");
}

#[test]
fn invalid_rules_are_refused() {
    for (id, label, pattern, capture) in [
        ("", "label", "FIXTURE", 0),
        ("local", "", "FIXTURE", 0),
        ("local", "label", "FIXTURE", 1),
        ("local", "label", "(FIXTURE", 0),
        ("local", "label", "FIXTURE)", 0),
        ("local", "label", "(?x) (FIXTURE # )", 0),
        ("local", "label", "(?x) # explanation", 0),
        ("local", "label", "F*", 0),
    ] {
        let refused = Redactor::builder()
            .rule(Rule::new(id, label, pattern, capture))
            .build();
        assert_eq!(refused.unwrap_err(), Error::InvalidRule, "{pattern}");
    }
}

#[test]
fn an_invalid_byte_cuts_the_line_for_quoted_assignments() {
    let filter = Redactor::builder().build().unwrap();
    // A stream flushed where the invalid byte stands.
    let flushed = |head: &str, tail: &str| {
        let mut stream = filter.stream();
        let mut first = stream.push(head).unwrap();
        first += &stream.flush().unwrap();
        let mut second = stream.push(tail).unwrap();
        second += &stream.finish().unwrap();
        [first.as_bytes(), &[0xff], second.as_bytes()].concat()
    };
    for (quote, label) in [('"', "double-quoted"), ('\'', "single-quoted")] {
        let shared = format!("api_key={quote}x_api_key={quote} other");
        let value = format!("{quote}[REDACTED:{label}]");
        let masked = format!("api_key={value}{quote}[REDACTED:{label}]");
        for (head, tail, expected) in [
            // The invalid byte stands after the shared quote, then before it.
            (
                shared.clone(),
                format!(" more{quote} after\n"),
                (masked.clone(), format!(" more{quote} after\n")),
            ),
            (
                shared.clone(),
                format!("{quote} after"),
                (masked.clone(), format!("{quote} after")),
            ),
            (
                format!("say {quote}"),
                format!("{shared}\n"),
                (format!("say {quote}"), format!("{masked}\n")),
            ),
        ] {
            let input = [head.as_bytes(), &[0xff], tail.as_bytes()].concat();
            let output = filter.bytes(&input);
            let expected = [expected.0.as_bytes(), &[0xff], expected.1.as_bytes()].concat();
            assert_eq!(output, expected, "{head:?} {tail:?}");
            assert_eq!(output, flushed(&head, &tail), "{head:?} {tail:?}");
            assert_eq!(filter.bytes(&output), output, "{head:?} {tail:?}");
        }
        // Every position on the line. At the start of the input a flush cuts
        // nothing, while the byte still stands on the line.
        let line = format!("say {shared} more{quote} after\n");
        for split in 1..=line.len() {
            let (head, tail) = line.split_at(split);
            let input = [head.as_bytes(), &[0xff], tail.as_bytes()].concat();
            let output = filter.bytes(&input);
            assert_eq!(output, flushed(head, tail), "{head:?} {tail:?}");
            assert_eq!(filter.bytes(&output), output, "{head:?} {tail:?}");
        }
    }
}

#[test]
fn complete_lines_beside_invalid_bytes_keep_the_one_shot_masking() {
    let filter = Redactor::builder().build().unwrap();
    for (quote, label) in [('"', "double-quoted"), ('\'', "single-quoted")] {
        let line = format!("api_key={quote}x_api_key={quote} public\n");
        let masked = format!("api_key={quote}[REDACTED:{label}]{quote} public\n");
        assert_eq!(filter.text(&line), masked);
        assert_eq!(filter.bytes(line.as_bytes()), masked.as_bytes());
        let unfinished = line.trim_end();
        assert_eq!(
            filter.bytes(unfinished.as_bytes()),
            filter.text(unfinished).as_bytes()
        );
        // The invalid bytes share no complete line, before or after it.
        let around = |middle: &str| {
            [
                &b"before \xff\n"[..],
                middle.as_bytes(),
                b"\xff after\n",
                middle.as_bytes(),
                b"\xff",
            ]
            .concat()
        };
        assert_eq!(filter.bytes(&around(&line)), around(&masked));
        // The last line of the input needs no line ending.
        let last = [&b"\xff\n"[..], unfinished.as_bytes()].concat();
        let expected = [&b"\xff\n"[..], masked.trim_end().as_bytes()].concat();
        assert_eq!(filter.bytes(&last), expected);
    }
}
