//! Tables of any text: columns stay aligned, no line is wider than the
//! terminal, a cut keeps whole characters, and nothing the README escapes
//! reaches the output.
//!
//! The property tests draw the same cases on every run, from [`SEED`]; a
//! failure prints the smallest case it found.

use cw_app::Env;
use cw_cli::{Cell, Color, Column, Probe, Role, Sink, Table, Terminal, escape};
use proptest::collection::vec;
use proptest::prelude::{Just, ProptestConfig, Strategy, any, prop_oneof};
use proptest::sample::select;
use proptest::test_runner::RngSeed;
use proptest::{option, prop_assert, prop_assert_eq, proptest};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const SEED: u64 = 0x39116;

/// Text whose width is not the sum of its characters' widths, or that a
/// terminal could take for more than text.
const PIECES: &[&str] = &[
    "a",
    "word ",
    " ",
    "…",
    "日本",
    "\u{301}",
    "e\u{301}",
    "\u{2764}\u{fe0f}",
    "\u{2764}\u{fe0e}",
    "\u{201c}\u{fe01}",
    "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
    "\u{1f44d}\u{1f3fd}",
    "\u{1f1fa}\u{1f1f8}",
    "\u{1f1fa}",
    "1\u{fe0f}\u{20e3}",
    "\u{200d}",
    "\u{200b}",
    "\u{fe0f}",
    "\u{644}\u{627}",
    "\u{1780}\u{17d2}\u{1780}",
    "\u{2d31}\u{2d7f}\u{2d31}",
    "\u{a4f8}\u{a4fc}",
    "\u{1100}\u{1161}\u{11a8}",
    "\n",
    "\r\n",
    "\t",
    "\u{1b}[31mred\u{1b}[0m",
    "\u{1b}]0;title\u{7}",
    "\u{9b}2J",
    "\u{7f}",
    "\u{85}",
    "\u{2028}",
    "\u{202e}",
    "\u{2066}",
];

const ROLES: [Role; 6] = [
    Role::Ok,
    Role::Warn,
    Role::Error,
    Role::Active,
    Role::Muted,
    Role::Neutral,
];

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A column's settings: right-aligned, and its place among the optional ones.
type Settings = (bool, Option<u32>);

fn config(cases: u32) -> ProptestConfig {
    ProptestConfig {
        cases,
        rng_seed: RngSeed::Fixed(SEED),
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

fn text() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        4 => select(PIECES).prop_map(str::to_owned),
        1 => any::<char>().prop_map(String::from),
    ];
    vec(piece, 0..24).prop_map(|pieces| pieces.concat())
}

/// A cell and the text it shows.
fn cell() -> impl Strategy<Value = (Cell, String)> {
    let shown = prop_oneof![
        1 => Just(None),
        6 => text().prop_map(Some),
    ];
    (shown, select(&ROLES[..])).prop_map(|(shown, role)| {
        let cell = Cell::from(shown.clone()).role(role);
        (cell, shown.unwrap_or_else(|| "-".to_owned()))
    })
}

fn settings() -> impl Strategy<Value = Vec<Settings>> {
    vec((any::<bool>(), option::of(0..3_u32)), 1..4)
}

fn rows() -> impl Strategy<Value = Vec<Vec<(Cell, String)>>> {
    vec(vec(cell(), 3), 1..5)
}

/// The column of these settings, with a header its floor of eight columns
/// covers.
fn column(number: usize, (right, optional): Settings) -> Column {
    let column = Column::new(format!("H{number}"));
    let column = if right { column.right() } else { column };
    match optional {
        Some(order) => column.optional(order),
        None => column,
    }
}

/// `out` without the colour codes a role paints with.
fn unpainted(out: &str) -> String {
    let mut plain = String::new();
    let mut rest = out;
    while let Some((before, after)) = rest.split_once("\u{1b}[") {
        plain.push_str(before);
        let digits = after.trim_start_matches(|code: char| code.is_ascii_digit() || code == ';');
        rest = digits.strip_prefix('m').unwrap_or(after);
    }
    plain.push_str(rest);
    plain
}

/// Whether a table may write `text`: nothing the README says is escaped.
fn is_shown_text(text: &str) -> bool {
    text.lines().all(|line| escape(line) == line)
}

/// Whether `rest`, what a cut left off, starts a character of its own: not a
/// mark that belongs to the one before it.
fn starts_whole(rest: &str) -> bool {
    rest.chars()
        .next()
        .is_none_or(|character| character.width() != Some(0))
}

/// The one column of `cell`, fitted to `width`: the record's line.
fn cut(cell: &str, width: usize) -> Result<String, Box<dyn std::error::Error>> {
    let table = Table::new([Column::new("H").truncatable()]).row([cell]);
    let out = table.render(Some(width), Color::Off);
    let line = out.lines().nth(1).ok_or("no line for the record")?;
    Ok(line.to_owned())
}

proptest! {
    #![proptest_config(config(512))]

    /// With no width nothing is cut, so every line is what the widths of its
    /// column's texts make it.
    #[test]
    fn a_table_with_no_width_pads_each_column_to_its_widest_text(
        settings in settings(),
        rows in rows(),
    ) {
        let mut table = Table::new(
            settings.iter().enumerate().map(|(number, each)| column(number, *each)),
        );
        let header = (0..3).map(|number| format!("H{number}")).collect();
        let mut lines: Vec<Vec<String>> = vec![header];
        for row in &rows {
            table.push(row.iter().map(|(cell, _)| cell.clone()));
            lines.push(row.iter().map(|(_, text)| escape(text).into_owned()).collect());
        }
        let widths: Vec<usize> = (0..settings.len())
            .map(|index| lines.iter().map(|line| line[index].width()).max().unwrap_or(0))
            .collect();
        let mut expected = String::new();
        for line in &lines {
            let cells: Vec<String> = settings
                .iter()
                .enumerate()
                .map(|(index, (right, _))| {
                    let pad = " ".repeat(widths[index] - line[index].width());
                    if *right {
                        format!("{pad}{}", line[index])
                    } else {
                        format!("{}{pad}", line[index])
                    }
                })
                .collect();
            expected.push_str(cells.join("  ").trim_end_matches(' '));
            expected.push('\n');
        }
        prop_assert_eq!(table.render(None, Color::Off), expected);
    }

    #[test]
    fn a_fitted_table_keeps_to_its_width_and_writes_only_text(
        settings in settings(),
        truncatable in vec(any::<bool>(), 3),
        rows in rows(),
        width in 1..70_usize,
    ) {
        let mut table = Table::new(settings.iter().enumerate().map(|(number, each)| {
            let column = column(number, *each);
            if truncatable[number] { column.truncatable() } else { column }
        }));
        for row in &rows {
            table.push(row.iter().map(|(cell, _)| cell.clone()));
        }
        let out = table.render(Some(width), Color::Off);
        prop_assert!(is_shown_text(&out), "{out:?}");
        prop_assert_eq!(out.lines().count(), rows.len() + 1);
        for line in out.lines() {
            prop_assert!(line.width() <= width, "{} wide: {line:?}", line.width());
        }
        // The header line names a column, so the records have one too.
        prop_assert!(out.starts_with(['H', ' ', '…']), "{out:?}");
        prop_assert!(!out.starts_with('\n'), "no column is left: {out:?}");

        let painted = unpainted(&table.render(Some(width), Color::On));
        for line in painted.lines() {
            prop_assert!(line.width() <= width, "painted {} wide: {line:?}", line.width());
        }
        prop_assert_eq!(painted, out);
    }

    /// Up to three cut columns and a last one of one character: that one
    /// stands at the same place on every line.
    #[test]
    fn a_column_after_cut_text_stays_aligned(
        settings in settings(),
        rows in rows(),
        width in 31..80_usize,
    ) {
        let columns = settings
            .iter()
            .enumerate()
            .map(|(number, each)| column(number, *each).truncatable())
            .chain([Column::new("|")]);
        let mut table = Table::new(columns);
        for row in &rows {
            let cells = row.iter().take(settings.len()).map(|(cell, _)| cell.clone());
            table.push(cells.chain([Cell::new("|")]));
        }
        let out = table.render(Some(width), Color::Off);
        let mut places = Vec::new();
        for line in out.lines() {
            let before = line.strip_suffix('|');
            prop_assert!(before.is_some(), "{line:?}");
            places.extend(before.map(UnicodeWidthStr::width));
        }
        prop_assert!(places.windows(2).all(|pair| pair[0] == pair[1]), "{places:?}\n{out}");
    }

    #[test]
    fn a_cut_value_is_a_whole_start_of_it_and_one_ellipsis(
        text in text(),
        width in 1..40_usize,
    ) {
        let value = escape(&text).into_owned();
        let shown = cut(&text, width).map_err(|error| {
            proptest::test_runner::TestCaseError::fail(error.to_string())
        })?;
        // Spaces at the end of a line are not written, so they need no room.
        let whole = value.trim_end_matches(' ');
        if value.width() <= width || (shown == whole && whole.width() <= width) {
            prop_assert_eq!(shown, whole);
            return Ok(());
        }
        let kept = shown.strip_suffix('…');
        prop_assert!(kept.is_some(), "{shown:?}");
        let kept = kept.unwrap_or_default();
        let rest = value.strip_prefix(kept);
        prop_assert!(rest.is_some(), "{shown:?} of {value:?}");
        prop_assert!(shown.width() <= width, "{} wide: {shown:?}", shown.width());
        prop_assert!(!kept.ends_with(['…', '\u{200d}']), "{shown:?}");
        prop_assert!(kept.is_empty() || kept.width() > 0, "only marks: {shown:?}");
        if !kept.is_empty() {
            prop_assert!(starts_whole(rest.unwrap_or_default()), "{shown:?} of {value:?}");
        }
    }
}

#[test]
fn a_cut_measures_an_emoji_presentation_sequence_as_a_whole() -> TestResult {
    let hearts = "\u{2764}\u{fe0f}".repeat(12);
    // Three hearts of two columns and the ellipsis; a fourth is one too many.
    assert_eq!(
        cut(&hearts, 8)?,
        format!("{}…", "\u{2764}\u{fe0f}".repeat(3))
    );
    assert_eq!(
        cut(&hearts, 9)?,
        format!("{}…", "\u{2764}\u{fe0f}".repeat(4))
    );
    Ok(())
}

#[test]
fn a_cut_never_splits_a_joined_emoji() -> TestResult {
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}";
    let text = format!("12345{family}67890");
    assert_eq!(cut(&text, 7)?, "12345…");
    assert_eq!(cut(&text, 8)?, format!("12345{family}…"));
    assert_eq!(cut(&text, 9)?, format!("12345{family}6…"));
    Ok(())
}

#[test]
fn a_cut_leaves_no_mark_alone_before_the_ellipsis() -> TestResult {
    assert_eq!(cut("\u{301}日本語", 2)?, "…");
    assert_eq!(cut("\u{301}日本語", 3)?, "\u{301}日…");
    Ok(())
}

#[test]
fn a_cut_after_an_ellipsis_of_the_text_writes_one() -> TestResult {
    assert_eq!(cut("123456…\u{301}XYZ", 8)?, "123456…");
    assert_eq!(cut("1234……XYZ", 7)?, "1234…");
    assert_eq!(cut("1234…XYZ", 6)?, "1234…");
    // One that a joiner makes part of the character before it.
    assert_eq!(cut("12\u{200d}…3456", 4)?, "1…");
    Ok(())
}

#[test]
fn the_last_column_stays_when_every_one_is_optional() -> TestResult {
    let table = Table::new([
        Column::new("NOTE").optional(1),
        Column::new("OWNER"),
        Column::new("TITLE").truncatable().optional(2),
    ])
    .row([
        Cell::new("a note"),
        Cell::absent(),
        Cell::new("the title of it"),
    ])
    .row([Cell::new("more"), Cell::absent(), Cell::new("second")]);
    let probe = Probe::terminal(Some(9));
    let terminal = Terminal::decide(&Env::default(), "notes", probe, None);
    let mut sink = Sink::new(terminal, Vec::new(), Vec::new());
    sink.emit(&"payload", |_| table)?;
    sink.finish()?;
    let (out, err) = sink.into_parts();
    assert_eq!(String::from_utf8(out)?, "TITLE\nthe titl…\nsecond\n");
    assert_eq!(
        String::from_utf8(err)?,
        "left out to fit the terminal: NOTE\n"
    );

    let fixed = Table::new([Column::new("PATH").optional(1)]).row(["src/output/table.rs"]);
    assert_eq!(fixed.render(Some(8), Color::Off), "PATH\nsrc/out…\n");
    Ok(())
}

#[test]
fn colored_trailing_spaces_match_plain_and_keep_to_width() {
    let table =
        Table::new([Column::new("H").truncatable()]).row([Cell::new("12345 ").role(Role::Warn)]);
    let plain = table.render(Some(5), Color::Off);
    let painted = table.render(Some(5), Color::On);
    let stripped = unpainted(&painted);
    assert_eq!(stripped, plain);
    for line in stripped.lines() {
        assert!(line.width() <= 5, "{} wide: {line:?}", line.width());
    }

    // Trailing spaces on a colored cell followed by empty or blank cells
    // are trimmed just as in uncolored output.
    let trailing_before_blank = Table::new([Column::new("A"), Column::new("B")])
        .row([Cell::new("foo ").role(Role::Warn), Cell::new("")])
        .row([Cell::new("bar ").role(Role::Ok), Cell::new("   ")]);
    assert_eq!(
        unpainted(&trailing_before_blank.render(Some(20), Color::On)),
        trailing_before_blank.render(Some(20), Color::Off)
    );
    assert_eq!(
        trailing_before_blank.render(Some(20), Color::On),
        "A     B\n\x1b[33mfoo\x1b[0m\n\x1b[32mbar\x1b[0m\n"
    );

    // Right-aligned colored final cell keeps its leading pad and trims
    // trailing spaces.
    let right_aligned = Table::new([Column::new("VAL").right().truncatable()])
        .row([Cell::new("a ").role(Role::Active)]);
    assert_eq!(
        unpainted(&right_aligned.render(Some(10), Color::On)),
        right_aligned.render(Some(10), Color::Off)
    );
    assert_eq!(
        right_aligned.render(Some(10), Color::On),
        "VAL\n \x1b[36ma\x1b[0m\n"
    );
}
