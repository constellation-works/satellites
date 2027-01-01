//! Fitting a table to the terminal: the shared cap, optional columns, empty
//! columns, never wider than the terminal, and `wrap` (design table-fit §7).

use cw_app::Env;
use cw_cli::{Cell, Column, Format, Probe, Sink, Table, Terminal, wrap};
use unicode_width::UnicodeWidthStr;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// `table` emitted as the human view on `probe`, with `format`: stdout and
/// stderr.
fn emit(
    table: &Table,
    probe: Probe,
    format: Option<Format>,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let terminal = Terminal::decide(&Env::default(), "notes", probe, format);
    let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
    sink.emit(&"payload", |_| table.clone())?;
    sink.finish()?;
    let (out, err) = sink.into_parts();
    Ok((String::from_utf8(out)?, String::from_utf8(err)?))
}

/// stdout and stderr of `table` on a terminal `width` columns wide.
fn at(table: &Table, width: usize) -> Result<(String, String), Box<dyn std::error::Error>> {
    emit(table, Probe::terminal(Some(width)), None)
}

fn letters(count: usize) -> String {
    ('a'..='z').cycle().take(count).collect()
}

/// `text` cut to `width` columns the way a table cuts it.
fn cut(text: &str, width: usize) -> String {
    format!("{}…", &text[..width - 1])
}

#[test]
fn cut_columns_share_one_cap() -> TestResult {
    // The design's example: prose of 120 and 55 columns, 70 to share.
    let (first, second) = (letters(120), letters(55));
    let table = Table::new([
        Column::new("ID"),
        Column::new("FIRST").truncatable(),
        Column::new("SECOND").truncatable(),
    ])
    .row([Cell::new("n1"), Cell::new(&first), Cell::new(&second)]);
    let (out, err) = at(&table, 76)?;
    let header = format!("ID  FIRST{}  SECOND", " ".repeat(30));
    let row = format!("n1  {}  {}", cut(&first, 35), cut(&second, 35));
    assert_eq!(out, format!("{header}\n{row}\n"));
    assert_eq!(err, "");
    Ok(())
}

#[test]
fn a_column_narrower_than_the_cap_is_whole() -> TestResult {
    let (first, second) = (letters(120), letters(55));
    let table = Table::new([
        Column::new("FIRST").truncatable(),
        Column::new("SHORT").truncatable(),
        Column::new("SECOND").truncatable(),
    ])
    .row([
        Cell::new(&first),
        Cell::new("tiny note"),
        Cell::new(&second),
    ]);
    // 9 + 2 gutters of 2 leave 87 for two columns: a cap of 43.
    let (out, _) = at(&table, 100)?;
    let row = out.lines().nth(1).ok_or("no row")?;
    assert_eq!(
        row,
        format!("{}  tiny note  {}", cut(&first, 43), cut(&second, 43))
    );
    Ok(())
}

#[test]
fn a_wide_header_is_a_floor() -> TestResult {
    let (first, second) = (letters(120), letters(55));
    let table = Table::new([
        Column::new("FIRST PROMPT").truncatable(),
        Column::new("NOTE").truncatable(),
    ])
    .row([Cell::new(&first), Cell::new(&second)]);
    // 22 columns: the header keeps 12, the other column gets 8.
    let (out, err) = at(&table, 22)?;
    assert_eq!(
        out,
        format!(
            "FIRST PROMPT  NOTE\n{}  {}\n",
            cut(&first, 12),
            cut(&second, 8)
        )
    );
    assert_eq!(err, "");
    Ok(())
}

/// One truncatable column, no empty column: the rendering the base kit gave,
/// pinned at widths where the table fits.
#[test]
fn one_truncatable_column_fits_as_before() -> TestResult {
    let table = Table::new([
        Column::new("ID"),
        Column::new("TITLE").truncatable(),
        Column::new("WORDS").right(),
    ])
    .row([
        Cell::new("n1"),
        Cell::new("Groceries for the week, and the list of what is left"),
        Cell::new("42"),
    ])
    .row([Cell::new("n22"), Cell::new("日本語のメモ"), Cell::new("7")]);
    for (width, expected) in [
        (
            80,
            "ID   TITLE                                                 WORDS\n\
             n1   Groceries for the week, and the list of what is left     42\n\
             n22  日本語のメモ                                              7\n",
        ),
        (
            40,
            "ID   TITLE                         WORDS\n\
             n1   Groceries for the week, and…     42\n\
             n22  日本語のメモ                      7\n",
        ),
        (
            20,
            "ID   TITLE     WORDS\n\
             n1   Groceri…     42\n\
             n22  日本語…       7\n",
        ),
    ] {
        let (out, err) = at(&table, width)?;
        assert_eq!(out, expected, "width {width}");
        assert_eq!(err, "");
    }
    // At its floor of eight the column takes 14 columns of 13, but the cut
    // wide characters print in seven: the line fits, so it stays as it was.
    let wide = Table::new([
        Column::new("A"),
        Column::new("B"),
        Column::new("NOTE").truncatable(),
    ])
    .row([Cell::new("x"), Cell::new("-"), Cell::new("漢字".repeat(30))]);
    assert_eq!(
        at(&wide, 13)?,
        ("A  B  NOTE\nx  -  漢字漢…\n".to_owned(), String::new())
    );
    Ok(())
}

fn optional_table() -> Table {
    Table::new([
        Column::new("ID"),
        Column::new("TOPICS").optional(2),
        Column::new("TITLE").truncatable(),
        Column::new("ROUTE").optional(1),
        Column::new("SIZE").right().optional(2),
    ])
    .row([
        Cell::new("n1"),
        Cell::new("alpha,beta"),
        Cell::new(letters(60)),
        Cell::new("main/inbox"),
        Cell::new("1200"),
    ])
}

#[test]
fn optional_columns_go_in_their_order_and_the_notice_names_them() -> TestResult {
    let table = optional_table();
    // Every column at 40: ID 2, TOPICS 10, ROUTE 10, SIZE 4 and 8 of gutters
    // leave the title 6, under its floor. ROUTE (order 1) goes first, though
    // TOPICS is further left; that leaves the title 18, still under 20, so
    // SIZE, the rightmost of order 2, goes next. The title has 24 then, and
    // TOPICS stays.
    let (out, err) = at(&table, 40)?;
    assert_eq!(
        out,
        format!(
            "ID  TOPICS      TITLE\nn1  alpha,beta  {}\n",
            cut(&letters(60), 24)
        )
    );
    assert_eq!(err, "left out to fit the terminal: ROUTE, SIZE\n");
    // At 30 TOPICS goes too, and the notice names all three in table order.
    let (out, err) = at(&table, 30)?;
    assert_eq!(out, format!("ID  TITLE\nn1  {}\n", cut(&letters(60), 26)));
    assert_eq!(err, "left out to fit the terminal: TOPICS, ROUTE, SIZE\n");
    // At 42, without ROUTE the title has 20: SIZE and TOPICS stay.
    let (out, err) = at(&table, 42)?;
    assert_eq!(
        out,
        format!(
            "ID  TOPICS      TITLE                 SIZE\nn1  alpha,beta  {}  1200\n",
            cut(&letters(60), 20)
        )
    );
    assert_eq!(err, "left out to fit the terminal: ROUTE\n");
    Ok(())
}

#[test]
fn optional_columns_stay_while_nothing_is_cut_below_the_readable_width() -> TestResult {
    let table = optional_table();
    // At 54 every other column and the gutters leave the title 20, the
    // readable width: every column stays and there is no notice.
    let (out, err) = at(&table, 54)?;
    assert_eq!(
        out,
        format!(
            "ID  TOPICS      TITLE                 ROUTE       SIZE\n\
             n1  alpha,beta  {}  main/inbox  1200\n",
            cut(&letters(60), 20)
        )
    );
    assert_eq!(err, "");
    // Short prose at a narrow width: nothing is cut, so nothing goes.
    let short = Table::new([
        Column::new("ID"),
        Column::new("TITLE").truncatable(),
        Column::new("ROUTE").optional(1),
    ])
    .row([Cell::new("n1"), Cell::new("short"), Cell::new("main")]);
    let (out, err) = at(&short, 21)?;
    assert_eq!(out, "ID  TITLE  ROUTE\nn1  short  main\n");
    assert_eq!(err, "");
    Ok(())
}

#[test]
fn an_optional_column_can_be_right_aligned_and_truncatable() -> TestResult {
    let table = Table::new([
        Column::new("ID"),
        Column::new("TITLE").truncatable(),
        Column::new("NOTE").truncatable().optional(1),
        Column::new("SIZE").right().optional(2),
    ])
    .row([
        Cell::new("n1"),
        Cell::new(letters(40)),
        Cell::new(letters(30)),
        Cell::new("7"),
    ]);
    // At 60, ID, SIZE and the gutters leave 48: the optional truncatable
    // column shares the cap of 24 and stays.
    let (out, err) = at(&table, 60)?;
    assert_eq!(
        out,
        format!(
            "ID  TITLE{}  NOTE{}  SIZE\nn1  {}  {}     7\n",
            " ".repeat(19),
            " ".repeat(20),
            cut(&letters(40), 24),
            cut(&letters(30), 24)
        )
    );
    assert_eq!(err, "");
    // Narrower: NOTE goes first; the right-aligned SIZE stays.
    let (out, err) = at(&table, 30)?;
    assert_eq!(
        out,
        format!(
            "ID  TITLE{}  SIZE\nn1  {}     7\n",
            " ".repeat(15),
            cut(&letters(40), 20)
        )
    );
    assert_eq!(err, "left out to fit the terminal: NOTE\n");
    Ok(())
}

#[test]
fn two_optional_columns_of_one_order_go_rightmost_first() -> TestResult {
    let table = Table::new([
        Column::new("ID"),
        Column::new("A").optional(1),
        Column::new("TITLE").truncatable(),
        Column::new("B").optional(1),
    ])
    .row([
        Cell::new("n1"),
        Cell::new("aaaaaaaa"),
        Cell::new(letters(40)),
        Cell::new("bbbbbbbb"),
    ]);
    // 2 + 8 + 8 + 6 gutters leave 18 at 42; without B, 28.
    let (out, err) = at(&table, 42)?;
    assert_eq!(
        out,
        format!(
            "ID  A         TITLE\nn1  aaaaaaaa  {}\n",
            cut(&letters(40), 28)
        )
    );
    assert_eq!(err, "left out to fit the terminal: B\n");
    Ok(())
}

#[test]
fn an_empty_column_is_left_out_only_with_a_width() -> TestResult {
    let table = Table::new([
        Column::new("ID"),
        Column::new("OWNER"),
        Column::new("TITLE"),
        Column::new("DASH"),
    ])
    .row([
        Cell::new("n1"),
        Cell::absent(),
        Cell::new("first"),
        Cell::new("-"),
    ])
    // A continuation row: empty text in every column but its own.
    .row([
        Cell::new(""),
        Cell::new(""),
        Cell::new("more"),
        Cell::absent(),
    ])
    // A short row: the missing cells hold no value either.
    .row([Cell::new("n2")]);
    let (out, err) = at(&table, 80)?;
    assert_eq!(
        out,
        "ID  TITLE  DASH\n\
         n1  first  -\n\
         \x20   more   -\n\
         n2  -      -\n"
    );
    assert_eq!(err, "", "an empty column has no notice");
    // No width: every column, header included.
    let (out, err) = emit(&table, Probe::terminal(None), None)?;
    assert_eq!(
        out,
        "ID  OWNER  TITLE  DASH\n\
         n1  -      first  -\n\
         \x20          more   -\n\
         n2  -      -      -\n"
    );
    assert_eq!(err, "");
    // Tab-separated: every field.
    let (out, _) = emit(&table, Probe::piped(), None)?;
    assert_eq!(out, "n1\t-\tfirst\t-\n\t\tmore\t-\nn2\t-\t-\t-\n");
    Ok(())
}

#[test]
fn empty_first_column_goes_and_all_absent_table_keeps_the_first() -> TestResult {
    // First column absent while a later column holds values: the first goes.
    let empty_first = Table::new([Column::new("ID"), Column::new("TITLE"), Column::new("DASH")])
        .row([Cell::absent(), Cell::new("first"), Cell::new("-")])
        .row([Cell::new(""), Cell::new("more"), Cell::absent()]);
    let (out, err) = at(&empty_first, 80)?;
    assert_eq!(out, "TITLE  DASH\nfirst  -\nmore   -\n");
    assert_eq!(err, "");
    let (out, err) = emit(&empty_first, Probe::terminal(None), None)?;
    assert_eq!(out, "ID  TITLE  DASH\n-   first  -\n    more   -\n");
    assert_eq!(err, "");
    let (out, err) = emit(&empty_first, Probe::piped(), None)?;
    assert_eq!(out, "-\tfirst\t-\n\tmore\t-\n");
    assert_eq!(err, "");

    // Every column absent or empty: the first column stays so each row has a line.
    let mut all_absent = Table::new([Column::new("IDENTIFIER"), Column::new("OWNER")])
        .row([Cell::absent(), Cell::absent()])
        .row([Cell::new(""), Cell::new("")]);
    all_absent.push(std::iter::empty::<Cell>());
    let (out, err) = at(&all_absent, 80)?;
    assert_eq!(out, "IDENTIFIER\n-\n\n-\n");
    assert_eq!(err, "");
    // Narrower than the retained first column's header: cut, never left out.
    let (out, err) = at(&all_absent, 4)?;
    assert_eq!(out, "IDE…\n-\n\n-\n");
    assert_eq!(err, "");
    let (out, err) = emit(&all_absent, Probe::terminal(None), None)?;
    assert_eq!(out, "IDENTIFIER  OWNER\n-           -\n\n-           -\n");
    assert_eq!(err, "");
    let (out, err) = emit(&all_absent, Probe::piped(), None)?;
    assert_eq!(out, "-\t-\n\t\n-\t-\n");
    assert_eq!(err, "");
    Ok(())
}

#[test]
fn zero_columns_keep_blank_table_lines_at_a_known_width() -> TestResult {
    let table = Table::new(std::iter::empty::<Column>()).row(["ignored"]);

    // The header and the one record each keep their line in table output.
    let (out, err) = at(&table, 80)?;
    assert_eq!(out, "\n\n");
    assert_eq!(err, "");
    Ok(())
}

/// Tables of every kind for the width sweep.
fn sweep_tables() -> Vec<Table> {
    let fixed = Table::new([
        Column::new("IDENTIFIER"),
        Column::new("STATUS"),
        Column::new("OWNER"),
        Column::new("SIZE (B)").right(),
    ])
    .row(["task-0001-alpha", "in-progress", "ana", "12000"])
    .row(["t2", "日本語の状態", "bo", "7"]);
    let prose = Table::new([
        Column::new("ID"),
        Column::new("FIRST PROMPT").truncatable(),
        Column::new("TOPICS").optional(2),
        Column::new("SUMMARY").truncatable(),
        Column::new("ROUTE").optional(1),
        Column::new("COUNT").right(),
    ])
    .row([
        Cell::new("s1"),
        Cell::new(letters(90)),
        Cell::new("a,b,c"),
        Cell::new("漢字".repeat(20)),
        Cell::new("x/y"),
        Cell::new("3"),
    ]);
    let first_truncatable = Table::new([Column::new("TITLE").truncatable(), Column::new("ID")])
        .row([Cell::new(letters(30)), Cell::new("n1")]);
    let wide_first = Table::new([Column::new("PATH"), Column::new("SIZE").right()])
        .row([Cell::new("漢".repeat(30)), Cell::new("1")]);
    vec![fixed, prose, first_truncatable, wide_first]
}

#[test]
fn no_line_is_ever_wider_than_the_terminal() -> TestResult {
    for (number, table) in sweep_tables().iter().enumerate() {
        for width in 1..=200 {
            let (out, err) = at(table, width)?;
            for line in out.lines() {
                assert!(
                    line.width() <= width,
                    "table {number} at {width}: {line:?} is {} wide",
                    line.width()
                );
            }
            assert_eq!(
                out.lines().count(),
                table.len() + 1,
                "table {number} at {width}"
            );
            if let Some(names) = err.strip_prefix("left out to fit the terminal: ") {
                assert!(!names.trim_end().is_empty());
            } else {
                assert_eq!(err, "", "table {number} at {width}");
            }
        }
    }
    Ok(())
}

#[test]
fn fixed_columns_are_left_out_from_the_right_and_named() -> TestResult {
    let table = &sweep_tables()[0];
    // IDENTIFIER 15, STATUS 12, OWNER 5, SIZE 8: 46 with gutters.
    let (out, err) = at(table, 45)?;
    assert_eq!(
        out,
        "IDENTIFIER       STATUS        OWNER\n\
         task-0001-alpha  in-progress   ana\n\
         t2               日本語の状態  bo\n"
    );
    assert_eq!(err, "left out to fit the terminal: SIZE (B)\n");
    // Only the first column fits.
    let (out, err) = at(table, 20)?;
    assert_eq!(out, "IDENTIFIER\ntask-0001-alpha\nt2\n");
    assert_eq!(
        err,
        "left out to fit the terminal: STATUS, OWNER, SIZE (B)\n"
    );
    // The first column alone is too wide: it is cut, never left out.
    let (out, _) = at(table, 10)?;
    assert_eq!(out, "IDENTIFIER\ntask-0001…\nt2\n");
    let (out, _) = at(table, 1)?;
    assert_eq!(out, "…\n…\n…\n");
    Ok(())
}

#[test]
fn optional_columns_go_before_any_other_when_the_line_cannot_fit() -> TestResult {
    let table = Table::new([
        Column::new("ID"),
        Column::new("STATUS"),
        Column::new("ROUTE").optional(1),
    ])
    .row(["n1", "in-progress", "main/inbox"]);
    // 2 + 11 + 10 + 4 = 27: at 26 the optional column goes, not STATUS.
    let (out, err) = at(&table, 26)?;
    assert_eq!(out, "ID  STATUS\nn1  in-progress\n");
    assert_eq!(err, "left out to fit the terminal: ROUTE\n");
    Ok(())
}

#[test]
fn optional_processing_can_remove_the_first_original_column() -> TestResult {
    let prose = Table::new([
        Column::new("SCOPE").optional(1),
        Column::new("TITLE").truncatable(),
        Column::new("OWNER"),
    ])
    .row([Cell::new("alpha"), Cell::new(letters(40)), Cell::new("ana")]);
    // 5 + 5 + 4 gutters leave TITLE 16 at 30, below the readable width of 20.
    // SCOPE is first, yet optional processing removes it and gives TITLE 23.
    let (out, err) = at(&prose, 30)?;
    assert_eq!(
        out,
        format!(
            "TITLE{}  OWNER\n{}  ana\n",
            " ".repeat(18),
            cut(&letters(40), 23)
        )
    );
    assert_eq!(err, "left out to fit the terminal: SCOPE\n");

    let fixed = Table::new([
        Column::new("SCOPE").optional(1),
        Column::new("STATUS"),
        Column::new("OWNER"),
    ])
    .row(["alpha", "in-progress", "ana"]);
    let (out, err) = at(&fixed, 18)?;
    assert_eq!(out, "STATUS       OWNER\nin-progress  ana\n");
    assert_eq!(err, "left out to fit the terminal: SCOPE\n");
    Ok(())
}

#[test]
fn right_edge_fallback_keeps_the_first_remaining_column() -> TestResult {
    // When the first original column is filtered out as empty, the first
    // remaining column survives the right-edge fallback and is cut only when
    // it alone exceeds the terminal.
    let empty_first = Table::new([
        Column::new("EMPTY"),
        Column::new("IDENTIFIER"),
        Column::new("STATUS"),
    ])
    .row([
        Cell::absent(),
        Cell::new("task-0001-alpha"),
        Cell::new("in-progress"),
    ]);
    let (out, err) = at(&empty_first, 20)?;
    assert_eq!(out, "IDENTIFIER\ntask-0001-alpha\n");
    assert_eq!(err, "left out to fit the terminal: STATUS\n");
    let (out, err) = at(&empty_first, 10)?;
    assert_eq!(out, "IDENTIFIER\ntask-0001…\n");
    assert_eq!(err, "left out to fit the terminal: STATUS\n");

    // Same when optional processing drops the first original column first.
    let optional_first = Table::new([
        Column::new("SCOPE").optional(1),
        Column::new("IDENTIFIER"),
        Column::new("STATUS"),
    ])
    .row(["alpha", "task-0001-alpha", "in-progress"]);
    let (out, err) = at(&optional_first, 20)?;
    assert_eq!(out, "IDENTIFIER\ntask-0001-alpha\n");
    assert_eq!(err, "left out to fit the terminal: SCOPE, STATUS\n");
    let (out, err) = at(&optional_first, 10)?;
    assert_eq!(out, "IDENTIFIER\ntask-0001…\n");
    assert_eq!(err, "left out to fit the terminal: SCOPE, STATUS\n");
    Ok(())
}

#[test]
fn piped_and_json_output_keep_every_field() -> TestResult {
    let table = &sweep_tables()[1];
    let (out, err) = emit(table, Probe::piped(), None)?;
    assert_eq!(
        out,
        format!(
            "s1\t{}\ta,b,c\t{}\tx/y\t3\n",
            letters(90),
            "漢字".repeat(20)
        )
    );
    assert_eq!(err, "");
    let (json, err) = emit(table, Probe::terminal(Some(10)), Some(Format::Json))?;
    assert_eq!(json, "\"payload\"\n");
    assert_eq!(err, "");
    Ok(())
}

#[test]
fn wrap_fits_every_line_and_indents_the_later_ones() {
    let text = "the quick brown fox jumps over the lazy dog and keeps running";
    let wrapped = wrap(text, Some(26), 6);
    assert_eq!(
        wrapped,
        "the quick brown fox\n      jumps over the lazy\n      dog and keeps\n      running"
    );
    for (number, line) in wrapped.lines().enumerate() {
        let text = if number == 0 {
            line
        } else {
            line.strip_prefix("      ")
                .unwrap_or_else(|| panic!("no indent: {line:?}"))
        };
        assert!(text.width() <= 20, "{line:?}");
    }
}

#[test]
fn wrap_keeps_line_breaks_and_breaks_a_long_word() {
    assert_eq!(
        wrap("one two\nthree\tfour five six", Some(12), 2),
        "one two\n  three four\n  five six"
    );
    assert_eq!(
        wrap("see abcdefghijklmnopqrstuvwxyz now", Some(10), 0),
        "see\nabcdefghij\nklmnopqrst\nuvwxyz now"
    );
    // Wide characters count two columns.
    assert_eq!(wrap("漢字漢字漢字", Some(8), 0), "漢字漢字\n漢字");
}

#[test]
fn wrap_measures_the_escaped_form() {
    // ESC prints as `\u{1b}`, six columns: `ab\u{1b}cd` is ten.
    let text = "xx ab\u{1b}cd";
    assert_eq!(wrap(text, Some(12), 0), "xx\nab\u{1b}cd");
    assert_eq!(wrap(text, Some(13), 0), text);
}

#[test]
fn wrap_measures_an_escaped_bidi_mark_as_its_escape() {
    // A right-to-left override has no columns of its own and prints as
    // `\u{202e}`, eight columns: `ab\u{202e}cd` is twelve.
    let text = "xx ab\u{202e}cd";
    assert_eq!(wrap(text, Some(14), 0), "xx\nab\u{202e}cd");
    assert_eq!(wrap(text, Some(15), 0), text);
    // A joiner after the mark joins the next character to the escape: the
    // escape, then `X`, then `y`, ten columns. The same holds after ESC,
    // whose escape is six.
    for (text, columns) in [("\u{202e}\u{200d}Xy", 10), ("ab\u{1b}\u{200d}Xy", 10)] {
        assert_eq!(
            wrap(text, Some(columns - 1), 0),
            text.replace('y', "\ny"),
            "{text:?}"
        );
        assert_eq!(wrap(text, Some(columns), 0), text, "{text:?}");
    }
}

#[test]
fn a_cut_column_keeps_its_whole_escaped_header() -> TestResult {
    // The header prints as `A\u{202e}B`, ten columns, and is the column's
    // floor: 10 + 2 + 8 fills the 20 columns exactly.
    let table = Table::new([
        Column::new("A\u{202e}B").truncatable(),
        Column::new("second").truncatable(),
    ])
    .row([Cell::new("text"), Cell::new(letters(20))]);
    let (out, err) = at(&table, 20)?;
    assert_eq!(out, "A\\u{202e}B  second\ntext        abcdefg…\n");
    assert_eq!(err, "");
    Ok(())
}

#[test]
fn wrap_leaves_the_text_alone_without_room() {
    let text = "a line that is long enough to wrap somewhere";
    assert_eq!(wrap(text, None, 0), text);
    assert_eq!(wrap(text, Some(17), 10), text);
    assert_eq!(wrap(text, Some(7), 0), text);
    assert_ne!(wrap(text, Some(18), 10), text);
}

/// The columns a wrapped line takes, as a terminal shows it.
fn shown(line: &str) -> usize {
    line.width()
}

#[test]
fn wrap_counts_an_emoji_presentation_sequence_as_one_two_column_unit() {
    let heart = "\u{2764}\u{fe0f}";
    assert_eq!(heart.width(), 2);
    for (width, indent) in [(18, 0), (40, 0), (26, 8), (40, 22)] {
        let room = width - indent;
        let text = heart.repeat(30);
        let wrapped = wrap(&text, Some(width), indent);
        let pad = " ".repeat(indent);
        let mut body = String::new();
        for (number, line) in wrapped.split('\n').enumerate() {
            let line = if number == 0 {
                line
            } else {
                line.strip_prefix(pad.as_str()).expect("indent")
            };
            assert!(shown(line) <= room, "{width}/{indent}: {line:?}");
            if number + 1 < wrapped.split('\n').count() {
                assert_eq!(shown(line), room / 2 * 2, "{width}/{indent}: {line:?}");
            }
            body.push_str(line);
        }
        // Nothing is split or dropped.
        assert_eq!(body, text, "{width}/{indent}");
    }
}

#[test]
fn wrap_keeps_a_sequence_whole_between_words_and_text_characters() {
    let heart = "\u{2764}\u{fe0f}";
    let text = format!("{heart}{heart}{heart}{heart} {heart}{heart}{heart}{heart}x");
    // Eight columns: four hearts per line, the word after the space on its own.
    assert_eq!(
        wrap(&text, Some(8), 0),
        format!("{0}{0}{0}{0}\n{0}{0}{0}{0}\nx", heart)
    );
    // A joiner sequence and a combining mark stay with their characters.
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let text = format!("{family}{family}{family}{family}{family}e\u{301}");
    let wrapped = wrap(&text, Some(8), 0);
    assert_eq!(wrapped.replace('\n', ""), text);
    for line in wrapped.lines() {
        assert!(shown(line) <= 8, "{line:?}");
        assert!(
            !line.starts_with(['\u{200d}', '\u{301}', '\u{fe0f}']),
            "{line:?}"
        );
    }
}

#[test]
fn wrap_unbounded_keeps_an_emoji_sequence_text() {
    let text = "\u{2764}\u{fe0f}".repeat(30);
    assert_eq!(wrap(&text, None, 0), text);
    assert_eq!(wrap(&text, Some(9), 2), text);
}

#[test]
fn wrap_drops_overflowing_trailing_whitespace() {
    assert_eq!(wrap("12345678 ", Some(12), 4), "12345678");
    assert_eq!(wrap("12345678\t", Some(12), 4), "12345678");
    assert_eq!(wrap("hello    \nworld", Some(10), 2), "hello\n  world");
    assert_eq!(wrap("          ", Some(8), 0), "");
    // Trailing whitespace that fits on the line is preserved.
    assert_eq!(wrap("hi ", Some(10), 0), "hi ");
}
