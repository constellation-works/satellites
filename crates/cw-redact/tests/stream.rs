//! Streaming through the public interface, with synthetic input only.

mod support;

use cw_redact::{Error, Redactor};

#[test]
fn overlapping_values_remain_one_run_across_flush() {
    for (values, input, expected) in [
        (
            vec![
                ("alpha", "ABCDEF"),
                ("beta", "DEFGHI"),
                ("gamma", "GHIJKL"),
                ("delta", "JKLMNO"),
            ],
            "xABCDEFGHIJKLMNOy",
            "x[REDACTED:alpha]y",
        ),
        (
            vec![("inner", "CDEF"), ("outer", "BCDEFG")],
            "ABCDEFG",
            "A[REDACTED:outer]",
        ),
        (
            vec![("left", "AB"), ("right", "EF"), ("bridge", "ABCDEFGH")],
            "ABCDEFGH",
            "[REDACTED:bridge]",
        ),
        (
            vec![("short", "DEF"), ("long", "ABCDEF")],
            "ABCDEF",
            "[REDACTED:long]",
        ),
        (
            vec![("first", "ABCDEF"), ("second", "GHIJKL")],
            "ABCDEFGHIJKL",
            "[REDACTED:first][REDACTED:second]",
        ),
        (
            vec![("zzz", "猫\n🐾"), ("aaa", "猫\n🐾")],
            "é猫\n🐾!",
            "é[REDACTED:aaa]!",
        ),
    ] {
        for reverse in [false, true] {
            let mut pairs = values.clone();
            if reverse {
                pairs.reverse();
            }
            let filter = Redactor::builder()
                .build()
                .unwrap()
                .with_values(pairs)
                .unwrap();
            assert_eq!(filter.text(input), expected);
            support::every_split(&filter, input, true).unwrap();
            let mut stream = filter.stream();
            let mut out = String::new();
            for ch in input.chars() {
                out += &stream.push(ch.encode_utf8(&mut [0; 4])).unwrap();
                out += &stream.flush().unwrap();
            }
            out += &stream.finish().unwrap();
            assert_eq!(out, expected);
        }
    }
}

#[test]
fn refusal_is_atomic_and_retry_can_finalize() {
    let filter = Redactor::builder()
        .max_pending_bytes(32)
        .build()
        .unwrap()
        .with_values([("pair", "aa")])
        .unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push(&"a".repeat(32)).unwrap(), "");
    for _ in 0..2 {
        assert_eq!(stream.push("a"), Err(Error::PendingLimit { limit: 32 }));
    }
    assert_eq!(stream.flush().unwrap(), "");
    let trailer = "q".repeat(48);
    let mut out = stream.push(&trailer).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, filter.text(&format!("{}{trailer}", "a".repeat(32))));
    let mut stream = filter.stream();
    let rejected = format!("line\n{}", "a".repeat(33));
    assert_eq!(
        stream.push(&rejected),
        Err(Error::PendingLimit { limit: 32 })
    );
    let mut out = stream.push(&rejected[..rejected.len() - 1]).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, "line\n[REDACTED:pair]");
}

#[test]
fn long_runs_are_not_split_at_the_line_limit() {
    let filter = Redactor::builder().value("pair", "aa").build().unwrap();
    let mut stream = filter.stream();
    for _ in 0..9000 {
        assert_eq!(stream.push("a").unwrap(), "");
        assert_eq!(stream.flush().unwrap(), "");
    }
    assert_eq!(stream.finish().unwrap(), "[REDACTED:pair]");
    let mut stream = filter.stream();
    assert_eq!(stream.push(&"a".repeat(65536)).unwrap(), "");
    let err = stream.push("a").unwrap_err();
    assert_eq!(err, Error::PendingLimit { limit: 65536 });
    assert_eq!(err.kind(), cw_base::Kind::Refused);
    for msg in [err.to_string(), format!("{err:?}")] {
        assert!(msg.contains("65536"));
        assert!(!msg.contains("aa") && !msg.contains("pair"));
    }
    assert_eq!(stream.finish().unwrap(), "[REDACTED:pair]");
}

#[test]
fn flush_waits_for_a_conservative_suffix_even_without_a_match() {
    let filter = Redactor::builder().value("sample", "abjc").build().unwrap();
    for text in ["jjj", "%6A%6A%6A", "%6"] {
        assert_eq!(filter.text(text), text);
        let mut stream = filter.stream();
        assert_eq!(stream.push(text).unwrap(), "");
        assert_eq!(stream.flush().unwrap(), "");
        assert_eq!(stream.push("!").unwrap(), "");
        assert_eq!(stream.flush().unwrap(), format!("{text}!"));
        assert_eq!(stream.finish().unwrap(), "");

        let mut stream = filter.stream();
        assert_eq!(stream.push(text).unwrap(), "");
        assert_eq!(stream.flush().unwrap(), "");
        assert_eq!(stream.finish().unwrap(), text);
    }
}

#[test]
fn interactive_prefix_and_line_boundaries() {
    for (value, visible) in [("ABCDEF", "password: "), (" value", "password:")] {
        let filter = Redactor::builder().value("test", value).build().unwrap();
        let mut stream = filter.stream();
        assert_eq!(stream.push("password: ").unwrap(), "");
        assert_eq!(stream.flush().unwrap(), visible);
        assert_eq!(
            format!("{visible}{}", stream.finish().unwrap()),
            "password: "
        );
    }
    let filter = Redactor::builder().max_pending_bytes(0).build().unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push("abc\nxyz").unwrap(), "abc\n");
    assert_eq!(stream.flush().unwrap(), "xyz");
    assert_eq!(stream.finish().unwrap(), "");
}

#[test]
fn private_blocks_and_shapes_are_rendered_only_when_ready() {
    let filter = Redactor::builder()
        .value("live", "DEMO1234")
        .build()
        .unwrap();
    for text in [
        "Authorization: Bearer DEMO1234tail\n",
        "Bearer DEMO1234\nnext\n",
        "-----BEGIN PRIVATE KEY-----\nmock\n-----END PRIVATE KEY-----\nafter",
        "-----BEGIN PRIVATE KEY-----\nmock\n",
    ] {
        support::every_split(&filter, text, false).unwrap();
    }
    let filter = Redactor::builder().build().unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push("-----BEGIN PRIVATE KEY-----\n").unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "");
    assert_eq!(stream.push(&"x".repeat(9000)).unwrap(), "");
    assert_eq!(
        stream.push("\n-----END PRIVATE KEY-----\n").unwrap(),
        "[REDACTED:private-key]\n"
    );
    assert_eq!(stream.finish().unwrap(), "");
}

#[test]
fn a_closed_block_flushes_without_a_newline_and_plain_dashes_are_bounded() {
    let filter = Redactor::builder().build().unwrap();
    let mut stream = filter.stream();
    let block = "-----BEGIN PRIVATE KEY-----\nsynthetic\n-----END PRIVATE KEY-----";
    let mut out = stream.push(block).unwrap();
    out += &stream.flush().unwrap();
    assert_eq!(out, filter.text(block));
    let dashes = "-".repeat(24000);
    let mut out = stream.push(&dashes).unwrap();
    assert!(out.len() >= dashes.len() - 8192);
    out += &stream.finish().unwrap();
    assert_eq!(out, dashes);
}

#[test]
fn a_tiny_budget_can_reject_a_prefix_and_accept_the_complete_value() {
    let filter = Redactor::builder()
        .value("test", "ABCDEF")
        .max_pending_bytes(0)
        .build()
        .unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push("ABC"), Err(Error::PendingLimit { limit: 0 }));
    assert_eq!(stream.push("ABCDEF!\n").unwrap(), "[REDACTED:test]!\n");
    assert_eq!(stream.finish().unwrap(), "");
}

#[test]
fn live_union_crosses_the_line_cap_and_newline() {
    let value = "abcd\nefgh";
    let filter = Redactor::builder().value("line", value).build().unwrap();
    let mut stream = filter.stream();
    let text = format!("{}{}!\n", "z".repeat(8188), value);
    let mut out = stream.push(&text[..8192]).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push(&text[8192..]).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, filter.text(&text));
}

#[test]
fn partial_header_is_bounded_and_complete_header_can_cross_the_line_limit() {
    let filter = Redactor::builder().build().unwrap();
    let mut stream = filter.stream();
    let input = format!("-----BEGIN {}", "A".repeat(20_000));
    let mut out = stream.push(&input).unwrap();
    assert!(out.len() >= input.len() - 8192);
    out += &stream.finish().unwrap();
    assert_eq!(out, input);

    let block = "-----BEGIN RSA PRIVATE KEY-----\nmock\n-----END RSA PRIVATE KEY-----\n";
    for before in [8169, 8190] {
        let input = format!("{}{block}", "z".repeat(before));
        let mut stream = filter.stream();
        let mut out = stream.push(&input[..8192]).unwrap();
        out += &stream.flush().unwrap();
        out += &stream.push(&input[8192..]).unwrap();
        out += &stream.finish().unwrap();
        assert_eq!(out, filter.text(&input));
    }
}

#[test]
fn failed_chunk_does_not_consume_a_partial_match_or_emit_a_finished_line() {
    let filter = Redactor::builder()
        .value("long", "ABCDEF")
        .value("pair", "aa")
        .max_pending_bytes(12)
        .build()
        .unwrap();
    let mut stream = filter.stream();
    assert_eq!(stream.push("before ABC").unwrap(), "");
    assert_eq!(
        stream.push("xyz\naccount\naaaaaaaaaaaaa"),
        Err(Error::PendingLimit { limit: 12 })
    );
    let mut out = stream.push("DEF!\n").unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, "before [REDACTED:long]!\n");
    let mut stream = filter.stream();
    let input = format!("{}{}", "a".repeat(100), "!".repeat(15));
    let mut out = stream.push(&input).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, filter.text(&input));
}

#[test]
fn partial_pem_header_is_buffered_across_flush_and_line_cap() {
    let filter = Redactor::builder().build().unwrap();
    let body = "BEGIN RSA PRIVATE KEY-----\nsynthetic\n-----END RSA PRIVATE KEY-----\n";
    let lead = "note PRIVATE KEY-----";
    let whole = format!("{lead}{body}");
    let expected = filter.text(&whole);
    assert!(expected.contains("[REDACTED:private-key]"));
    assert!(!expected.contains("synthetic"));

    let mut stream = filter.stream();
    let mut out = stream.push(lead).unwrap();
    out += &stream.flush().unwrap();
    assert_eq!(out, "note PRIVATE KEY");
    out += &stream.push(body).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, expected);

    let suffix = "PRIVATE KEY-----";
    let pad = "z".repeat(8192 - suffix.len());
    let lead = format!("{pad}{suffix}");
    let whole = format!("{lead}{body}");
    let expected = filter.text(&whole);
    let mut stream = filter.stream();
    let mut out = stream.push(&lead).unwrap();
    out += &stream.flush().unwrap();
    assert_eq!(out, format!("{pad}PRIVATE KEY"));
    assert!(!out.contains("synthetic"));
    out += &stream.push(body).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, expected);

    let mut stream = filter.stream();
    let mut out = stream.push("note PRIVATE KEY-----").unwrap();
    out += &stream.flush().unwrap();
    let dashes = "-".repeat(24_000);
    let pushed = stream.push(&dashes).unwrap();
    assert!(pushed.len() >= dashes.len() - 8192);
    out += &pushed;
    out += &stream.finish().unwrap();
    assert_eq!(out, format!("note PRIVATE KEY-----{dashes}"));

    let prefix = "note PRIVATE KEY-----";
    let mut stream = filter.stream();
    let mut out = stream.push(prefix).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, prefix);
    assert_eq!(out, filter.text(prefix));

    let mut stream = filter.stream();
    let mut out = stream.push(&lead).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, lead);
    assert_eq!(out, filter.text(&lead));
}

#[test]
fn complete_private_key_block_releases_and_unclosed_block_masks_at_eof() {
    let filter = Redactor::builder().build().unwrap();
    let block = "-----BEGIN RSA PRIVATE KEY-----\nsynthetic\n-----END RSA PRIVATE KEY-----";
    let mut stream = filter.stream();
    let mut out = stream.push(block).unwrap();
    out += &stream.flush().unwrap();
    assert_eq!(stream.finish().unwrap(), "");
    assert_eq!(out, "[REDACTED:private-key]");
    assert_eq!(out, filter.text(block));

    let pad = "q".repeat(8192 - block.len());
    let input = format!("{pad}{block}");
    let mut stream = filter.stream();
    let mut out = stream.push(&input).unwrap();
    out += &stream.flush().unwrap();
    assert_eq!(stream.finish().unwrap(), "");
    assert_eq!(out, filter.text(&input));
    assert!(!out.contains("synthetic"));

    let open = "-----BEGIN RSA PRIVATE KEY-----\nsynthetic";
    let mut stream = filter.stream();
    let mut out = stream.push(open).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, "[REDACTED:private-key]");
    assert_eq!(out, filter.text(open));

    let lead = "note PRIVATE KEY-----";
    let open = "BEGIN RSA PRIVATE KEY-----\nsynthetic";
    let whole = format!("{lead}{open}");
    let mut stream = filter.stream();
    let mut out = stream.push(lead).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push(open).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, "note PRIVATE KEY[REDACTED:private-key]");
    assert_eq!(out, filter.text(&whole));
    assert!(!out.contains("synthetic"));
}

#[test]
fn a_private_key_delimiter_consumes_its_whole_span() {
    let filter = Redactor::builder().build().unwrap();
    let header = "-----BEGIN RSA PRIVATE KEY-----";
    let marker = "[REDACTED:private-key]";
    for extra in 0..5 {
        let line = format!("{header}{}END RSA PRIVATE KEY-----", "-".repeat(extra));
        for separator in ["", "\n"] {
            let input = format!("{line}{separator}synthetic body");
            assert_eq!(filter.text(&input), marker);

            let mut stream = filter.stream();
            assert_eq!(stream.push(&input).unwrap(), "");
            assert_eq!(stream.finish().unwrap(), marker);

            for split in header.len()..=line.len() {
                let mut stream = filter.stream();
                assert_eq!(stream.push(&input[..split]).unwrap(), "");
                assert_eq!(stream.flush().unwrap(), "", "extra {extra}, split {split}");
                assert_eq!(stream.push(&input[split..]).unwrap(), "");
                assert_eq!(stream.finish().unwrap(), marker);
            }
        }
    }

    // Five fresh hyphens start a complete footer, even for an empty body.
    let complete = format!("{header}-----END RSA PRIVATE KEY-----");
    let mut stream = filter.stream();
    assert_eq!(stream.push(&complete).unwrap(), "");
    assert_eq!(stream.flush().unwrap(), marker);
    assert_eq!(stream.finish().unwrap(), "");
}

#[test]
fn completed_blocks_and_following_text_keep_their_own_boundaries() {
    let filter = Redactor::builder().build().unwrap();
    let block = "-----BEGIN RSA PRIVATE KEY-----\nsynthetic\n-----END RSA PRIVATE KEY-----";
    let marker = "[REDACTED:private-key]";
    for split in 1..=5 {
        let text = format!("{}ok\n", "-".repeat(split));
        let cases = [
            (block, marker, split),
            (text.as_str(), text.as_str(), split),
            ("Bar\n", "Bar\n", 1),
        ];
        for (suffix, expected, offset) in cases {
            for at_cap in [false, true] {
                let pad = if at_cap {
                    "z".repeat(8192 - block.len() - offset)
                } else {
                    String::new()
                };
                let input = format!("{pad}{block}{suffix}");
                let cut = pad.len() + block.len() + offset;
                let mut stream = filter.stream();
                let mut out = stream.push(&input[..cut]).unwrap();
                if !at_cap {
                    out += &stream.flush().unwrap();
                }
                out += &stream.push(&input[cut..]).unwrap();
                out += &stream.finish().unwrap();
                assert_eq!(out, format!("{pad}{marker}{expected}"));
            }
        }
    }
}

#[test]
fn ordinary_lines_after_a_complete_block_are_released_promptly() {
    let filter = Redactor::builder().build().unwrap();
    let input = concat!(
        "-----BEGIN RSA PRIVATE KEY-----\nsynthetic\n-----END RSA PRIVATE KEY-----",
        "BEGIN RSA PRIVATE KEY-----\nordinary line\n",
    );
    let mut stream = filter.stream();
    assert_eq!(stream.push(input).unwrap(), filter.text(input));
    assert_eq!(stream.finish().unwrap(), "");
}

#[test]
fn a_long_label_preserves_a_later_header_at_the_line_cap() {
    let filter = Redactor::builder().build().unwrap();
    let block = "-----BEGIN RSA PRIVATE KEY-----\nsynthetic\n-----END RSA PRIVATE KEY-----\n";
    for split in ["-----BEGIN ".len(), "-----BEGIN RSA PRIVATE KEY----".len()] {
        let mut lead = String::from("-----BEGIN ");
        lead.push_str(&"A".repeat(8192 - lead.len() - split));
        let mut stream = filter.stream();
        let mut out = stream.push(&format!("{lead}{block}")).unwrap();
        out += &stream.finish().unwrap();
        assert_eq!(out, format!("{lead}[REDACTED:private-key]\n"));
    }
}

#[test]
fn flush_can_hide_a_straddling_shape() {
    let filter = Redactor::builder().build().unwrap();
    let token = format!("sk-{}", "A".repeat(25));
    assert_eq!(filter.text(&token), "[REDACTED:api-key]");

    // Hide: no finalized segment holds the whole shape, so the stream
    // misses what one-shot finds.
    let mut stream = filter.stream();
    let mut out = stream.push(&token[..13]).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push(&token[13..]).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, token);
}

#[test]
fn token_edges_preserve_identifier_context_across_flush_and_line_cap() {
    let filter = Redactor::builder().max_pending_bytes(0).build().unwrap();
    let token = format!("sk-{}", "A".repeat(25));
    for (left, right, expected) in [
        ("abc", token.as_str(), format!("abc{token}")),
        ("é", &token, format!("é{token}")),
        (&token, "_éx", format!("{token}_éx")),
        (&token, "\u{301}", format!("{token}\u{301}")),
        (&token, "-é", format!("{token}-é")),
        ("!", &token, "![REDACTED:api-key]".into()),
        (&token, "!", "[REDACTED:api-key]!".into()),
        (&token, "", "[REDACTED:api-key]".into()),
    ] {
        assert_eq!(filter.text(&format!("{left}{right}")), expected);
        for pad in [String::new(), " ".repeat(8192 - left.len())] {
            let mut stream = filter.stream();
            let mut out = stream.push(&format!("{pad}{left}")).unwrap();
            out += &stream.flush().unwrap();
            assert_eq!(stream.flush().unwrap(), "");
            out += &stream.push("").unwrap();
            out += &stream.push(right).unwrap();
            out += &stream.finish().unwrap();
            assert_eq!(out, format!("{pad}{expected}"));
        }
    }
}

#[test]
fn a_flush_waits_for_the_end_of_a_complete_token() {
    let filter = Redactor::builder().build().unwrap();
    let token = format!("sk-{}", "A".repeat(25));
    for suffix in ["X", "-", "-X", "_", "Xé"] {
        let input = format!("{token}{suffix}");
        let mut stream = filter.stream();
        let mut out = stream.push(&token).unwrap();
        assert_eq!(stream.flush().unwrap(), "");
        for ch in suffix.chars() {
            out += &stream.push(&ch.to_string()).unwrap();
            out += &stream.flush().unwrap();
        }
        out += &stream.finish().unwrap();
        assert_eq!(out, filter.text(&input));
    }
    let mut stream = filter.stream();
    assert_eq!(stream.push(&format!("{token}-")).unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "");
    assert_eq!(stream.finish().unwrap(), "[REDACTED:api-key]");
}

#[test]
fn a_token_ending_in_a_possible_header_at_the_cap_keeps_its_boundary() {
    let filter = Redactor::builder().build().unwrap();
    for tail in ["-", "-----BE", "-----BEGIN"] {
        let token = format!("sk-{}{}", "A".repeat(25), tail);
        let line = format!("{}{token}", " ".repeat(8192 - token.len()));
        for suffix in ["", "!", "é", " "] {
            let mut stream = filter.stream();
            let mut out = stream.push(&line).unwrap();
            out += &stream.flush().unwrap();
            out += &stream.push(suffix).unwrap();
            out += &stream.finish().unwrap();
            assert_eq!(out.trim_start(), filter.text(&format!("{token}{suffix}")));
        }
    }
}

#[test]
fn a_possible_header_shifts_across_a_waiting_token_at_the_cap() {
    let filter = Redactor::builder().build().unwrap();
    let token = format!("sk-{}-----", "A".repeat(25));
    let line = format!("{}{token}", " ".repeat(8192 - token.len()));
    let mut stream = filter.stream();
    let mut out = stream.push(&line).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push("-BEGIN PRIVATE KEY-----\nfixture\n").unwrap();
    out += &stream.finish().unwrap();
    let input = format!("{line}-BEGIN PRIVATE KEY-----\nfixture\n");
    assert!(!out.contains("fixture"));
    assert!(!out.contains("sk-"));
    assert_eq!(out, filter.text(&input));
}

#[test]
fn provider_tokens_and_pending_headers_stay_together() {
    let filter = Redactor::builder().build().unwrap();
    for width in [18, 25] {
        let token = format!("sk-{}", "A".repeat(width));
        for prefix in ["-----BEGIN ", "-----BEGIN RSA"] {
            let first = format!("{token}{prefix}");
            for tail in ["sample\n", " PRIVATE KEY-----\nfixture\n"] {
                let input = format!("{first}{tail}");
                let mut stream = filter.stream();
                let mut out = stream.push(&first).unwrap();
                out += &stream.flush().unwrap();
                out += &stream.push(tail).unwrap();
                out += &stream.finish().unwrap();
                assert!(!out.contains("sk-"));
                assert_eq!(out, filter.text(&input));
            }
        }
    }
}

#[test]
fn moving_the_segment_edge_keeps_overlapping_live_runs_intact() {
    let filter = Redactor::builder().value("live", "!sk-A").build().unwrap();
    let first = format!("pad !sk-{}-----BEGIN RSA ", "A".repeat(25));
    for tail in ["sample\n", "PRIVATE KEY-----\nfixture\n"] {
        let mut stream = filter.stream();
        let mut out = stream.push(&first).unwrap();
        out += &stream.flush().unwrap();
        out += &stream.push(tail).unwrap();
        out += &stream.finish().unwrap();
        assert_eq!(out, filter.text(&format!("{first}{tail}")));
        assert_eq!(out.matches("[REDACTED:live]").count(), 1);
    }
}

#[test]
fn a_token_can_continue_in_the_next_segment_within_the_line_budget() {
    let filter = Redactor::builder().build().unwrap();
    let token = format!("sk-{}", "A".repeat(50));
    let pad = " ".repeat(8192 - 28);
    for suffix in ["!", "é"] {
        let input = format!("{pad}{token}{suffix}");
        let mut stream = filter.stream();
        let mut out = stream.push(&input[..8192]).unwrap();
        out += &stream.flush().unwrap();
        out += &stream.push(&input[8192..]).unwrap();
        out += &stream.finish().unwrap();
        assert_eq!(out, filter.text(&input));
    }

    let mut stream = filter.stream();
    let long = format!("{token}{}", "-".repeat(2 * 8192));
    let mut out = stream.push(&long).unwrap();
    assert!(!out.is_empty());
    out += &stream.finish().unwrap();
    assert!(!out.contains("sk-"));
}

#[test]
fn a_token_moves_when_its_own_rule_accepts_the_next_character() {
    let filter = Redactor::builder().build().unwrap();
    // A dot ends most provider tokens and continues this one.
    let head = format!("ghs_{}", "A".repeat(40));
    let pad = " ".repeat(8192 - head.len());
    for tail in [".BBBB.CCCC", "..BBBB", ".", ".é", ".BBBB!", ".BBBB\nnext"] {
        let input = format!("{pad}{head}{tail}");
        let expected = filter.text(&input);
        for flush in [false, true] {
            let mut stream = filter.stream();
            let mut out = stream.push(&input[..8192]).unwrap();
            if flush {
                out += &stream.flush().unwrap();
            }
            for ch in tail.chars() {
                out += &stream.push(&ch.to_string()).unwrap();
            }
            out += &stream.finish().unwrap();
            assert_eq!(out, expected, "tail {tail:?}, flush {flush}");
        }
    }

    // The same character still ends a token whose rule does not accept it.
    let other = format!("ghp_{}", "A".repeat(40));
    let mut stream = filter.stream();
    assert_eq!(stream.push(&format!("{pad}{other}")).unwrap(), "");
    assert_eq!(
        stream.push(".").unwrap(),
        format!("{pad}[REDACTED:github-token]")
    );
    assert_eq!(stream.finish().unwrap(), ".");
}

#[test]
fn a_live_neighbor_still_ends_a_token_that_could_continue() {
    let filter = Redactor::builder().value("live", ".BBBB").build().unwrap();
    let head = format!("ghs_{}", "A".repeat(40));
    let pad = " ".repeat(8192 - head.len());
    let mut stream = filter.stream();
    let mut out = stream.push(&format!("{pad}{head}.BBBB!")).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, format!("{pad}[REDACTED:github-token][REDACTED:live]!"));

    // A live run that overlaps the token moves with it.
    let filter = Redactor::builder().value("live", "!ghs_A").build().unwrap();
    let pad = " ".repeat(8192 - head.len() - 1);
    let input = format!("{pad}!{head}.BBBB end");
    let mut stream = filter.stream();
    let mut out = stream.push(&input).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, filter.text(&input));
}

#[test]
fn a_token_longer_than_the_line_has_its_first_line_masked() {
    let filter = Redactor::builder().build().unwrap();
    let marker = "[REDACTED:github-token]";
    let head = format!("ghs_{}", "A".repeat(40));
    for start in [0, 8192 - head.len()] {
        let pad = " ".repeat(start);
        for token in [
            format!("{head}{}", "A".repeat(9000)),
            format!("{head}.{}", "A".repeat(9000)),
        ] {
            // One-shot masks the whole token. The stream can miss the rest.
            let rest = &token[8192..];
            assert_eq!(
                filter.text(&format!("{pad}{token}")),
                format!("{pad}{marker}")
            );
            // The exception to parity: one-shot sees the identifier character
            // after the end and leaves the token alone. The stream does not.
            let suppressed = format!("{pad}{token}é");
            assert_eq!(filter.text(&suppressed), suppressed);
            for end in ["", "é"] {
                let mut stream = filter.stream();
                let mut out = stream.push(&format!("{pad}{token}{end}")).unwrap();
                out += &stream.finish().unwrap();
                assert_eq!(out, format!("{pad}{marker}{rest}{end}"), "start {start}");
            }
        }
    }

    // A token that fits in the line keeps the identifier check.
    let pad = " ".repeat(8192 - head.len());
    let input = format!("{pad}{head}.BBBBé");
    let mut stream = filter.stream();
    let mut out = stream.push(&input).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, input);
    assert_eq!(filter.text(&input), input);
}

#[test]
fn a_moved_token_keeps_the_context_before_the_cut() {
    let filter = Redactor::builder().build().unwrap();
    let head = format!("ghs_{}", "A".repeat(40));
    let prefixes = [
        "api_key=",
        "api_key=\"",
        "api_key='",
        "see x-api-key: ",
        "\nx-api-key: ",
        "\nauthorization: token ",
        "note authorization: token ",
        "bearer ",
        "?key=",
        "aws_secret_access_key = ",
        "https://user:",
    ];
    // The last scalar suppresses the token rule, so only context can mask it.
    let tails = [
        "é@host",
        ".é@host",
        ".BBBBé@host",
        ".BBBB_é@host next",
        "BBBBé@host\nnext",
    ];
    for prefix in prefixes {
        let pad = ";".repeat(8192 - head.len() - prefix.len());
        for tail in tails {
            let input = format!("{pad}{prefix}{head}{tail}");
            let one_shot = filter.text(&input);
            assert!(!one_shot.contains("ghs_"), "{prefix:?} {tail:?}");
            for flush in [false, true] {
                let mut stream = filter.stream();
                let mut out = stream.push(&input[..8192]).unwrap();
                if flush {
                    out += &stream.flush().unwrap();
                }
                for ch in tail.chars() {
                    out += &stream.push(&ch.to_string()).unwrap();
                }
                out += &stream.finish().unwrap();
                assert!(!out.contains("ghs_"), "{prefix:?} {tail:?}");
                assert!(!out.contains("BBBB"), "{prefix:?} {tail:?}");
                // A scheme word stays in the first segment with its own marker.
                if !prefix.contains("token") {
                    assert_eq!(out, one_shot, "{prefix:?} {tail:?}");
                }
            }
        }
    }
}

#[test]
fn a_moved_token_keeps_live_matches_and_key_blocks_around_it() {
    let filter = Redactor::builder().value("live", "WXYZ").build().unwrap();
    let head = format!("ghs_{}", "A".repeat(40));
    let prefix = "WXYZ; api_key=";
    let pad = ";".repeat(8192 - head.len() - prefix.len());
    for tail in [
        ".é; WXYZ end\nWXYZ",
        ".é; -----BEGIN PRIVATE KEY-----\nfixture\n",
        ".é\napi_key=demo; plain",
    ] {
        let input = format!("{pad}{prefix}{head}{tail}");
        let mut stream = filter.stream();
        let mut out = stream.push(&input[..8192]).unwrap();
        for ch in tail.chars() {
            out += &stream.push(&ch.to_string()).unwrap();
        }
        out += &stream.finish().unwrap();
        assert_eq!(out, filter.text(&input), "{tail:?}");
    }

    // The cut before a possible key header also moves back to the token.
    let head = format!("{head}-----BE");
    let pad = ";".repeat(8192 - head.len() - prefix.len());
    let input = format!("{pad}{prefix}{head}Gé; plain");
    let mut stream = filter.stream();
    let mut out = stream.push(&input[..8192]).unwrap();
    out += &stream.push(&input[8192..]).unwrap();
    out += &stream.finish().unwrap();
    assert!(!out.contains("ghs_"));
    assert_eq!(out, filter.text(&input));
}

#[test]
fn waiting_for_a_token_edge_respects_caps_and_partial_headers() {
    let filter = Redactor::builder().build().unwrap();
    let token = format!("sk-{}", "A".repeat(25));
    let pad = " ".repeat(8192 - token.len());
    let mut stream = filter.stream();
    assert_eq!(stream.push(&format!("{pad}{token}")).unwrap(), "");
    assert_eq!(stream.flush().unwrap(), "");
    assert_eq!(
        stream.push("!").unwrap(),
        format!("{pad}[REDACTED:api-key]")
    );
    assert_eq!(stream.finish().unwrap(), "!");

    let mut stream = filter.stream();
    let mut out = stream.push(&token).unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push("---").unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push("--BEGIN PRIVATE KEY-----\nfixture\n").unwrap();
    out += &stream.finish().unwrap();
    // The token alphabet extends into the header, so the two spans merge.
    let input = format!("{token}-----BEGIN PRIVATE KEY-----\nfixture\n");
    assert_eq!(filter.text(&input), "[REDACTED:api-key]");
    assert_eq!(out, filter.text(&input));
}

#[test]
fn live_overlap_survives_suppression_of_an_edge_token() {
    let filter = Redactor::builder().value("api-key", "BBB").build().unwrap();
    let token = format!("sk-{}BBB{}", "A".repeat(12), "C".repeat(12));
    let input = format!("x{token}");
    let expected = format!("xsk-{}[REDACTED:api-key]{}", "A".repeat(12), "C".repeat(12));
    assert_eq!(filter.text(&input), expected);
    let mut stream = filter.stream();
    let mut out = stream.push("x").unwrap();
    out += &stream.flush().unwrap();
    out += &stream.push(&token).unwrap();
    out += &stream.finish().unwrap();
    assert_eq!(out, expected);
}

#[test]
fn live_neighbors_allow_token_matches_on_either_side() {
    let plain = Redactor::builder().build().unwrap();
    let live = Redactor::builder().value("neighbor", "é").build().unwrap();
    let token = format!("sk-{}", "A".repeat(25));
    for (left, right, expected) in [
        ("é", token.as_str(), "[REDACTED:neighbor][REDACTED:api-key]"),
        (token.as_str(), "é", "[REDACTED:api-key][REDACTED:neighbor]"),
    ] {
        let input = format!("{left}{right}");
        assert_eq!(plain.text(&input), input);
        assert_eq!(live.text(&input), expected);
        // The line cap fixes the segment edge even if the live matcher
        // retains a suffix of the first chunk until the second arrives.
        for pad in [String::new(), " ".repeat(8192 - left.len())] {
            let mut stream = live.stream();
            let mut out = stream.push(&format!("{pad}{left}")).unwrap();
            out += &stream.push(right).unwrap();
            out += &stream.finish().unwrap();
            assert_eq!(out, format!("{pad}{expected}"));
        }
    }
}

#[test]
fn flush_can_create_a_word_boundary_or_line_start_for_context_rules() {
    let filter = Redactor::builder().build().unwrap();
    for (prefix, rest, whole, flushed) in [
        (
            "x",
            "Bearer demo",
            "xBearer demo",
            "xBearer [REDACTED:bearer]",
        ),
        (
            "see ",
            "x-api-key: demo tail",
            "see x-api-key: [REDACTED:assignment] tail",
            "see x-api-key: [REDACTED:header]",
        ),
    ] {
        let input = format!("{prefix}{rest}");
        assert_eq!(filter.text(&input), whole);
        support::every_split(&filter, &input, false).unwrap();

        let mut stream = filter.stream();
        let mut out = stream.push(prefix).unwrap();
        out += &stream.flush().unwrap();
        out += &stream.push(rest).unwrap();
        out += &stream.finish().unwrap();
        assert_eq!(out, flushed);
    }
}

/// Only a whole line shows whether the quotes on it pair up. Until then, the
/// text after the shared quote can be the start of a value.
#[test]
fn a_cut_line_keeps_the_text_after_a_shared_quote_masked() {
    let filter = Redactor::builder().build().unwrap();
    let head = "api_key=\"x_api_key=\" other";
    let masked = "api_key=\"[REDACTED:double-quoted]\"[REDACTED:double-quoted]";
    // At a flush, on both sides of the cut.
    for (first, second, expected) in [
        (head, " more\"\n", format!("{masked} more\"\n")),
        ("say \"", &format!("{head}\n"), format!("say \"{masked}\n")),
    ] {
        let mut stream = filter.stream();
        let mut out = stream.push(first).unwrap();
        out += &stream.flush().unwrap();
        out += &stream.push(second).unwrap();
        out += &stream.finish().unwrap();
        assert_eq!(out, expected);
    }
    // At the line limit.
    let pad = format!("{} ", ".".repeat(8191 - head.len()));
    let mut stream = filter.stream();
    let out = stream.push(&format!("{pad}{head} more\"\n")).unwrap();
    assert_eq!(out, format!("{pad}{masked} more\"\n"));
    assert_eq!(stream.finish().unwrap(), "");
    // A line that ends after a flush between lines is whole.
    let mut stream = filter.stream();
    let mut out = stream.push("first\n").unwrap() + &stream.flush().unwrap();
    out += &stream.push("api_key=\"x_api_key=\" public\n").unwrap();
    assert_eq!(out, "first\napi_key=\"[REDACTED:double-quoted]\" public\n");
}
