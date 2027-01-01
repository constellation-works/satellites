//! The sink: stdout carries only the payload, and tables follow STD-01.

use cw_app::Env;
use cw_cli::{Cell, Column, Format, Probe, Role, Sink, Table, Terminal, TextSpan};
use serde::Serialize;

const NOTES: [Note; 2] = [
    Note {
        id: "n1",
        title: Some("draft"),
    },
    Note {
        id: "n2",
        title: None,
    },
];

const DETAIL_COMPACT: &str = concat!(
    "{\"id\":\"n1\",\"tags\":[\"draft\",\"wip\"],\"owner\":{\"name\":\"ana\",\"admin\":true},",
    "\"links\":[]}\n",
);

const DETAIL_PRETTY: &str = concat!(
    "{\n  \"id\": \"n1\",\n  \"tags\": [\n    \"draft\",\n    \"wip\"\n  ],",
    "\n  \"owner\": {\n    \"name\": \"ana\",\n    \"admin\": true\n  },\n  \"links\": []\n}\n",
);

/// DEL and the C1 controls, which `serde_json` writes raw, between ordinary
/// text, a tab and a line break, a character just outside each range and one
/// beyond ASCII.
const CONTROLS: &str = "a\u{7f}b\u{80}c\u{85}d\u{9f}e\t\n\u{7e}\u{a0}é\u{1b}";

/// The characters that are not controls and still break a line or reorder
/// it: the line and paragraph separators and the bidirectional formatting
/// characters.
const RESHAPING: &str = concat!(
    "\u{61c}\u{200e}\u{200f}\u{2028}\u{2029}",
    "\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}",
    "\u{2066}\u{2067}\u{2068}\u{2069}",
);

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Serialize)]
struct Note {
    id: &'static str,
    title: Option<&'static str>,
}

#[derive(Serialize)]
struct Owner {
    name: &'static str,
    admin: bool,
}

/// A structured payload with a nested object, an array and an empty array,
/// so pretty output differs from compact at every level.
#[derive(Serialize)]
struct Detail {
    id: &'static str,
    tags: Vec<&'static str>,
    owner: Option<Owner>,
    links: Vec<u32>,
}

struct Unserializable;

impl Serialize for Unserializable {
    fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
        Err(serde::ser::Error::custom("cannot encode"))
    }
}

#[test]
fn text_spans_escape_before_painting_and_respect_colour() -> TestResult {
    for (probe, expected) in [
        (
            Probe::terminal(None),
            "Priority: \x1b[33mhigh\\u{1b}[31m\x1b[0m\n",
        ),
        (Probe::piped(), "Priority: high\\u{1b}[31m\n"),
    ] {
        let mut sink = sink(probe, None);
        sink.emit_text_spans(&"high\x1b[31m", |value| {
            vec![
                TextSpan::new("Priority: "),
                TextSpan::new(*value).role(Role::Warn),
            ]
        })?;
        sink.finish()?;
        assert_eq!(String::from_utf8(sink.into_parts().0)?, expected);
    }
    let mut sink = sink(Probe::piped(), Some(Format::Json));
    sink.emit_text_spans(&"value", |_| panic!("JSON must not build spans"))?;
    sink.finish()?;
    assert_eq!(String::from_utf8(sink.into_parts().0)?, "\"value\"\n");
    Ok(())
}

#[test]
fn text_spans_keep_trailing_newline_outside_colour_reset() -> TestResult {
    for (spans, colored, plain) in [
        (
            vec![TextSpan::new("ok\n").role(Role::Ok)],
            "\x1b[32mok\x1b[0m\n",
            "ok\n",
        ),
        (
            vec![TextSpan::new("ok\n").role(Role::Ok), TextSpan::new("")],
            "\x1b[32mok\x1b[0m\n",
            "ok\n",
        ),
        (
            vec![TextSpan::new("ok\n\n").role(Role::Ok)],
            "\x1b[32mok\x1b[0m\n\n",
            "ok\n\n",
        ),
    ] {
        let mut tty_sink = sink(Probe::terminal(None), None);
        tty_sink.emit_text_spans(&(), |_| spans.clone())?;
        tty_sink.finish()?;
        assert_eq!(String::from_utf8(tty_sink.into_parts().0)?, colored);

        let mut piped_sink = sink(Probe::piped(), None);
        piped_sink.emit_text_spans(&(), |_| spans.clone())?;
        piped_sink.finish()?;
        assert_eq!(String::from_utf8(piped_sink.into_parts().0)?, plain);
    }
    Ok(())
}

#[test]
fn stderr_prefix_is_coloured_when_only_stderr_is_a_terminal() -> TestResult {
    let mut probe = Probe::piped();
    probe.stderr = true;
    let mut sink = sink(probe, None);
    sink.emit(&NOTES[..], table)?;
    sink.warn("careful");
    let _exit = sink.report(
        &cw_base::Error::new(
            cw_base::Kind::Internal,
            "boom",
            std::io::Error::other("failed"),
        ),
        None,
    );
    sink.finish()?;
    let (out, err) = sink.into_parts();
    assert_eq!(String::from_utf8(out)?, "n1\tdraft\nn2\t-\n");
    assert_eq!(
        String::from_utf8(err)?,
        "\x1b[33mwarning:\x1b[0m careful\n\x1b[31merror:\x1b[0m failed\n"
    );
    Ok(())
}

#[test]
fn json_encode_failure_returns_error_and_writes_nothing() -> TestResult {
    let mut out_sink = sink(Probe::piped(), Some(Format::Json));
    assert!(matches!(
        out_sink.emit(&Unserializable, |_| Table::default()),
        Err(cw_cli::Error::Encode(_))
    ));
    assert!(matches!(
        out_sink.emit_text(&Unserializable, |_| String::new()),
        Err(cw_cli::Error::Encode(_))
    ));
    assert!(matches!(
        out_sink.emit_text_spans(&Unserializable, |_| Vec::new()),
        Err(cw_cli::Error::Encode(_))
    ));
    out_sink.finish()?;
    let (out, err) = out_sink.into_parts();
    assert!(out.is_empty());
    assert!(err.is_empty());
    Ok(())
}

fn table(notes: &[Note]) -> Table {
    let mut table = Table::new([Column::new("ID"), Column::new("TITLE")]);
    for note in notes {
        table.push([
            Cell::new(note.id),
            Cell::from(note.title.map(str::to_owned)),
        ]);
    }
    table
}

fn sink(probe: Probe, format: Option<Format>) -> Sink<Vec<u8>, Vec<u8>> {
    let terminal = Terminal::decide(&Env::default(), "notes", probe, format);
    Sink::new(terminal, Vec::new(), Vec::new())
}

/// Emit `table` as the human view in a sink on `probe`, and return stdout.
fn render(table: &Table, probe: Probe) -> Result<String, Box<dyn std::error::Error>> {
    let mut sink = sink(probe, None);
    sink.emit(&(), |()| table.clone())?;
    sink.finish()?;
    Ok(String::from_utf8(sink.into_parts().0)?)
}

#[test]
fn stdout_carries_only_the_payload_in_every_mode() -> TestResult {
    // stdout on a terminal, stderr redirected, so the stderr is plain.
    let mut redirected = Probe::terminal(None);
    redirected.stderr = false;
    let cases = [
        (redirected, None, "ID  TITLE\nn1  draft\nn2  -\n"),
        (Probe::piped(), None, "n1\tdraft\nn2\t-\n"),
        (
            Probe::piped(),
            Some(Format::Json),
            "[{\"id\":\"n1\",\"title\":\"draft\"},{\"id\":\"n2\",\"title\":null}]\n",
        ),
    ];
    for (probe, format, expected) in cases {
        let mut sink = sink(probe, format);
        sink.notice("2 notes");
        sink.emit(&NOTES[..], table)?;
        sink.warn("the store is old");
        sink.finish()?;
        let (out, err) = sink.into_parts();
        assert_eq!(String::from_utf8(out)?, expected);
        assert_eq!(
            String::from_utf8(err)?,
            "2 notes\nwarning: the store is old\n"
        );
    }
    Ok(())
}

#[test]
fn a_table_is_borderless_with_one_line_per_record() -> TestResult {
    let table = Table::new([
        Column::new("NAME"),
        Column::new("SIZE (B)").right(),
        Column::new("NOTE"),
    ])
    .row([Cell::new("alpha"), Cell::new("7"), Cell::absent()])
    .row([Cell::new("b"), Cell::new("1200"), Cell::new("kept")]);
    assert_eq!(
        render(&table, Probe::terminal(None))?,
        "NAME   SIZE (B)  NOTE\n\
         alpha         7  -\n\
         b          1200  kept\n"
    );
    Ok(())
}

#[test]
fn a_value_is_cut_with_one_ellipsis_only_on_a_terminal() -> TestResult {
    let long = "a title much longer than the terminal is wide";
    let table = Table::new([Column::new("ID"), Column::new("TITLE").truncatable()])
        .row([Cell::new("n1"), Cell::new(long)]);
    let narrow = render(&table, Probe::terminal(Some(20)))?;
    assert_eq!(narrow, "ID  TITLE\nn1  a title much lo…\n");
    assert_eq!(narrow.matches('…').count(), 1);
    // A kept part that already ends in `…` gets no second one.
    let ellipsis = Table::new([Column::new("TITLE").truncatable()]).row([Cell::new("123456…AB")]);
    assert_eq!(
        render(&ellipsis, Probe::terminal(Some(8)))?,
        "TITLE\n123456…\n"
    );
    // Piped, and on a terminal of unknown width, nothing is cut.
    assert_eq!(render(&table, Probe::piped())?, format!("n1\t{long}\n"));
    assert_eq!(
        render(&table, Probe::terminal(None))?,
        format!("ID  TITLE\nn1  {long}\n")
    );
    Ok(())
}

#[test]
fn widths_are_measured_in_display_columns() -> TestResult {
    let table = Table::new([Column::new("NAME"), Column::new("NEXT")])
        .row([Cell::new("日本語"), Cell::new("x")])
        .row([Cell::new("abc"), Cell::new("y")]);
    // Three wide characters take six columns, so `abc` pads to six.
    assert_eq!(
        render(&table, Probe::terminal(None))?,
        "NAME    NEXT\n日本語  x\nabc     y\n"
    );
    let cut = Table::new([Column::new("ID"), Column::new("TITLE").truncatable()])
        .row([Cell::new("n1"), Cell::new("漢字漢字漢字漢字漢字")]);
    // Twelve columns leave eight for the title: three wide characters and `…`.
    assert_eq!(
        render(&cut, Probe::terminal(Some(12)))?,
        "ID  TITLE\nn1  漢字漢…\n"
    );
    Ok(())
}

#[test]
fn control_characters_in_a_value_are_escaped() -> TestResult {
    let table = Table::new([Column::new("ID"), Column::new("TITLE")])
        .row([Cell::new("n1"), Cell::new("red\u{1b}[31m\tline\nnext\u{7}")]);
    assert_eq!(
        render(&table, Probe::terminal(None))?,
        "ID  TITLE\nn1  red\\u{1b}[31m\\tline\\nnext\\u{7}\n"
    );
    assert_eq!(
        render(&table, Probe::piped())?,
        "n1\tred\\u{1b}[31m\\tline\\nnext\\u{7}\n"
    );
    Ok(())
}

/// A line separator and a right-to-left override are not control characters,
/// yet one breaks the line on many terminals and the other reorders the rest
/// of it. A zero-width joiner and text beyond ASCII change neither.
#[test]
fn separators_and_bidi_marks_in_a_cell_are_escaped_on_one_line() -> TestResult {
    let table = Table::new([Column::new("ID"), Column::new("TITLE")]).row([
        Cell::new("n1"),
        Cell::new("up\u{2028}n2  forged\u{202e}txt.exe a\u{200d}b café 漢字"),
    ]);
    let title = "up\\u{2028}n2  forged\\u{202e}txt.exe a\u{200d}b café 漢字";
    assert_eq!(
        render(&table, Probe::terminal(None))?,
        format!("ID  TITLE\nn1  {title}\n")
    );
    assert_eq!(render(&table, Probe::piped())?, format!("n1\t{title}\n"));
    Ok(())
}

/// Every character of the set, in a value and in free text, which keeps its
/// line breaks and tabs and nothing else.
#[test]
fn every_separator_and_bidi_mark_is_escaped_in_values_and_text() -> TestResult {
    let escaped = RESHAPING
        .chars()
        .map(|character| format!("\\u{{{:x}}}", u32::from(character)))
        .collect::<String>();
    assert_eq!(cw_cli::escape(RESHAPING), escaped);
    assert_eq!(
        cw_cli::escape("a\u{200d}b\u{fe0f} é"),
        "a\u{200d}b\u{fe0f} é"
    );

    let mut sink = sink(Probe::piped(), None);
    sink.emit_text(&"payload", |_| format!("one\n\t{RESHAPING}"))?;
    sink.notice(RESHAPING);
    sink.finish()?;
    let (out, err) = sink.into_parts();
    assert_eq!(String::from_utf8(out)?, format!("one\n\t{escaped}\n"));
    assert_eq!(String::from_utf8(err)?, format!("{escaped}\n"));
    Ok(())
}

#[test]
fn notice_and_warn_escape_every_control_character() -> TestResult {
    let hostile = "path\nforged error: boom\r\ttab\u{1b}[31m";
    let escaped = "path\\nforged error: boom\\r\\ttab\\u{1b}[31m";
    let mut sink = sink(Probe::piped(), None);
    sink.notice(hostile);
    sink.warn(hostile);
    sink.finish()?;
    assert_eq!(
        String::from_utf8(sink.into_parts().1)?,
        format!("{escaped}\nwarning: {escaped}\n")
    );
    Ok(())
}

#[test]
fn multiline_stderr_needs_an_explicit_lines_call() -> TestResult {
    let mut sink = sink(Probe::piped(), None);
    sink.notice_lines(["first\nline", "second\rline"]);
    sink.warn_lines(["first\nline", "second\rline"]);
    sink.finish()?;
    assert_eq!(
        String::from_utf8(sink.into_parts().1)?,
        "first\\nline\nsecond\\rline\nwarning: first\\nline\nwarning: second\\rline\n"
    );
    Ok(())
}

#[test]
fn an_empty_list_writes_no_header_and_json_still_writes_its_array() -> TestResult {
    for (probe, format, expected) in [
        (Probe::terminal(None), None, ""),
        (Probe::piped(), None, ""),
        (Probe::piped(), Some(Format::Json), "[]\n"),
    ] {
        let mut sink = sink(probe, format);
        sink.emit(&NOTES[..0], table)?;
        sink.finish()?;
        assert_eq!(String::from_utf8(sink.into_parts().0)?, expected);
    }
    Ok(())
}

fn detail() -> Detail {
    Detail {
        id: "n1",
        tags: vec!["draft", "wip"],
        owner: Some(Owner {
            name: "ana",
            admin: true,
        }),
        links: Vec::new(),
    }
}

#[test]
fn json_is_compact_by_default_and_pretty_only_when_opted_in() -> TestResult {
    // The expected bytes are pinned here. The pretty form must also match what
    // `to_writer_pretty` writes plus a line break, the call the Scribe adopter
    // makes today.
    assert_eq!(serde_json::to_string(&detail())? + "\n", DETAIL_COMPACT);
    let mut written = Vec::new();
    serde_json::to_writer_pretty(&mut written, &detail())?;
    written.push(b'\n');
    assert_eq!(String::from_utf8(written)?, DETAIL_PRETTY);
    for probe in [Probe::piped(), Probe::terminal(Some(20))] {
        // Default: compact, on every JSON path.
        let mut compact = sink(probe, Some(Format::Json));
        compact.emit(&detail(), |_| Table::default())?;
        compact.emit_text(&detail(), |_| String::new())?;
        compact.emit_text_spans(&detail(), |_| Vec::new())?;
        compact.finish()?;
        assert_eq!(
            String::from_utf8(compact.into_parts().0)?,
            format!("{DETAIL_COMPACT}{DETAIL_COMPACT}{DETAIL_COMPACT}")
        );

        // Opted in: pretty, on the same three paths, one line break after each.
        let mut pretty = sink(probe, Some(Format::Json)).pretty_json();
        pretty.emit(&detail(), |_| Table::default())?;
        pretty.emit_text(&detail(), |_| String::new())?;
        pretty.emit_text_spans(&detail(), |_| Vec::new())?;
        pretty.finish()?;
        assert_eq!(
            String::from_utf8(pretty.into_parts().0)?,
            format!("{DETAIL_PRETTY}{DETAIL_PRETTY}{DETAIL_PRETTY}")
        );
    }
    Ok(())
}

#[test]
fn pretty_json_leaves_tables_and_plain_lines_unchanged() -> TestResult {
    for (probe, expected) in [
        (Probe::terminal(None), "ID  TITLE\nn1  draft\nn2  -\n"),
        (Probe::piped(), "n1\tdraft\nn2\t-\n"),
    ] {
        let mut sink = sink(probe, None).pretty_json();
        sink.emit(&NOTES[..], table)?;
        sink.finish()?;
        assert_eq!(String::from_utf8(sink.into_parts().0)?, expected);
    }
    Ok(())
}

#[test]
fn json_escapes_del_and_c1_controls_compact_and_pretty() -> TestResult {
    let payload = serde_json::json!({ "note": CONTROLS, CONTROLS: ["\u{85}"] });
    for pretty in [false, true] {
        let mut sink = sink(Probe::piped(), Some(Format::Json));
        if pretty {
            sink = sink.pretty_json();
        }
        sink.emit(&payload, |_| Table::default())?;
        sink.emit_text(&payload, |_| String::new())?;
        sink.emit_text_spans(&payload, |_| Vec::new())?;
        sink.finish()?;
        let written = String::from_utf8(sink.into_parts().0)?;

        // Nothing but plain ASCII control characters is left raw.
        assert!(
            !written.contains(|character: char| matches!(character, '\u{7f}'..='\u{9f}')),
            "{written:?}"
        );
        for escape in ["\\u007f", "\\u0080", "\\u0085", "\\u009f"] {
            assert!(written.contains(escape), "{escape} in {written:?}");
        }
        // The U+0000–U+001F escapes are serde_json's own, and a character
        // beyond the C1 range stays as it was.
        assert!(written.contains("\\t\\n~"), "{written:?}");
        assert!(written.contains("é\\u001b"), "{written:?}");
        assert!(written.contains("\u{7e}\u{a0}é"), "{written:?}");

        // Every document parses back to the original value.
        let parsed = serde_json::Deserializer::from_str(&written).into_iter::<serde_json::Value>();
        let documents = parsed.collect::<Result<Vec<_>, _>>()?;
        assert_eq!(
            documents,
            [payload.clone(), payload.clone(), payload.clone()]
        );
    }
    Ok(())
}

#[test]
fn json_escapes_separators_and_bidi_marks_and_parses_back() -> TestResult {
    let payload = serde_json::json!({ "note": RESHAPING, RESHAPING: ["a\u{200d}b é"] });
    for pretty in [false, true] {
        let mut sink = sink(Probe::piped(), Some(Format::Json));
        if pretty {
            sink = sink.pretty_json();
        }
        sink.emit(&payload, |_| Table::default())?;
        sink.finish()?;
        let written = String::from_utf8(sink.into_parts().0)?;
        assert!(!written.contains(|character| RESHAPING.contains(character)));
        for character in RESHAPING.chars() {
            let escape = format!("\\u{:04x}", u32::from(character));
            assert_eq!(
                written.matches(&escape).count(),
                2,
                "{escape} in {written:?}"
            );
        }
        assert!(written.contains("a\u{200d}b é"), "{written:?}");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&written)?,
            payload
        );
    }
    Ok(())
}

#[test]
fn json_without_such_characters_is_unchanged_byte_for_byte() -> TestResult {
    let payload = serde_json::json!({
        "text": "tab\t line\n esc\u{1b} quote\" back\\ é \u{a0} \u{200d} \u{2027} \u{202f}"
    });
    let mut sink = sink(Probe::piped(), Some(Format::Json));
    sink.emit(&payload, |_| Table::default())?;
    sink.finish()?;
    assert_eq!(
        String::from_utf8(sink.into_parts().0)?,
        serde_json::to_string(&payload)? + "\n"
    );
    Ok(())
}

/// Backspace, form feed and carriage return take short escapes like tab and
/// line feed; another C0 control takes `\u00XX`. The README names these.
#[test]
fn json_writes_short_escapes_for_backspace_form_feed_and_carriage_return() -> TestResult {
    let payload = serde_json::json!({ "text": "a\u{8}b\tc\nd\u{c}e\rf\u{1}" });
    let mut sink = sink(Probe::piped(), Some(Format::Json));
    sink.emit(&payload, |_| Table::default())?;
    sink.finish()?;
    assert_eq!(
        String::from_utf8(sink.into_parts().0)?,
        "{\"text\":\"a\\bb\\tc\\nd\\fe\\rf\\u0001\"}\n"
    );
    Ok(())
}
