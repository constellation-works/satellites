//! Borderless tables (STD-01 R14, R15) and the piped form of the same rows
//! (STD-01 R9).
//!
//! As a table: one header row, exactly one line per record, two-space
//! gutters, numbers right-aligned, `-` for an absent cell. Widths are
//! measured in terminal display columns, so a wide character counts two.
//! Piped: one tab-separated line per record and no header.
//!
//! When a width is given (stdout is a terminal), the table is fitted to it:
//!
//! 1. Columns with no value in any row (every cell absent or empty text) are
//!    left out first, with no notice; when every column has no value, the
//!    first column stays so each record still has a line.
//! 2. Truncatable columns that must shrink are cut to one shared cap, each
//!    kept at or above its floor, and a cut value ends in a single `…`.
//! 3. While that cap is below [`READABLE_WIDTH`] and cuts some column, or the
//!    line cannot fit at all, optional columns are left out in ascending
//!    order, two of the same order rightmost first (including the first
//!    original column when marked optional), but never the last column
//!    shown.
//! 4. While the line still cannot fit, remaining columns are left out from the
//!    right. The first remaining column stays, and is cut only when it alone
//!    is too wide.
//!
//! The columns left out in steps 3 and 4 are named for the sink's notice.
//! With no width nothing is cut or left out.
//!
//! Every cell is escaped first ([`super::escape`]), so a value cannot break
//! its line or reach the terminal as control.

use unicode_width::UnicodeWidthStr;

use super::escape::escape;
use super::style::{Color, Role};
use super::unit::units;

/// The narrowest a truncatable column shrinks to, unless its header is
/// wider.
const MIN_TRUNCATED_WIDTH: usize = 8;

/// The cap below which a cut prose column is not worth reading: while the
/// shared cap is below it, optional columns are left out first.
const READABLE_WIDTH: usize = 20;

/// What an absent cell shows.
const ABSENT: &str = "-";

/// Where a column's cells sit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Align {
    /// Text.
    #[default]
    Left,
    /// Numbers.
    Right,
}

/// A column: its header and how its cells are laid out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Column {
    header: String,
    align: Align,
    truncate: bool,
    optional: Option<u32>,
}

impl Column {
    /// A left-aligned column that is never cut. A numeric column carries its
    /// unit in the header (`DURATION (ms)`), not in every cell.
    #[must_use]
    pub fn new(header: impl Into<String>) -> Self {
        Self {
            header: header.into(),
            align: Align::Left,
            truncate: false,
            optional: None,
        }
    }

    /// The narrowest this column is cut to, when it is truncatable: never
    /// narrower than its header as the table writes it, escaped.
    fn floor(&self) -> usize {
        MIN_TRUNCATED_WIDTH.max(escape(&self.header).width())
    }

    /// The same column, right-aligned: for numbers.
    #[must_use]
    pub fn right(self) -> Self {
        Self {
            align: Align::Right,
            ..self
        }
    }

    /// The same column, which may be cut to fit a terminal. Mark only a
    /// column whose full value the program shows elsewhere, in a detail
    /// command or its JSON (STD-01 R15).
    #[must_use]
    pub fn truncatable(self) -> Self {
        Self {
            truncate: true,
            ..self
        }
    }

    /// The same column, which may be left out to fit a terminal. Optional
    /// columns go in ascending `order`, whatever their position; of two with
    /// the same `order` the rightmost goes first. They go while the cut
    /// prose would be narrower than 20 columns, or while the line cannot fit
    /// at all, and, on that fitted-table path with stdout still open, the
    /// sink names them in one notice on stderr, in table order. The last
    /// column shown always stays, optional or not, so every record keeps its
    /// text; it is cut when it alone is too wide. Combines
    /// with [`Column::right`] and [`Column::truncatable`]. Mark only a column
    /// whose value the program shows elsewhere, in a detail command or its
    /// JSON.
    #[must_use]
    pub fn optional(self, order: u32) -> Self {
        Self {
            optional: Some(order),
            ..self
        }
    }
}

/// A table rendered for a terminal, and the headers of the columns left out
/// to fit it, in table order.
#[derive(Debug, Default)]
pub(crate) struct Rendered {
    pub(crate) text: String,
    pub(crate) left_out: Vec<String>,
}

/// The widths one set of shown columns takes at a terminal width.
struct Fitted {
    widths: Vec<usize>,
    /// The shared cap, when it cuts some column.
    cap: Option<usize>,
}

/// One cell: its text, or nothing, and the role it is coloured in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cell {
    text: Option<String>,
    role: Role,
}

impl Cell {
    /// A cell holding `text`, with no colour.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            role: Role::Neutral,
        }
    }

    /// An absent value: it shows as `-`, never as blank.
    #[must_use]
    pub fn absent() -> Self {
        Self::default()
    }

    fn text(&self) -> &str {
        self.text.as_deref().unwrap_or(ABSENT)
    }

    /// The same cell, coloured in `role` where colour is on.
    #[must_use]
    pub fn role(self, role: Role) -> Self {
        Self { role, ..self }
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::new(text)
    }
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::new(text)
    }
}

impl<T: Into<Cell>> From<Option<T>> for Cell {
    fn from(value: Option<T>) -> Self {
        value.map_or_else(Self::absent, Into::into)
    }
}

/// The human view of a list: columns and one row per record.
///
/// A row shorter than the columns shows `-` in each missing cell; cells past
/// the last column are not shown.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    columns: Vec<Column>,
    rows: Vec<Vec<Cell>>,
}

impl Table {
    /// A table with these columns and no rows.
    ///
    /// With no columns, table-format output is a blank header line followed
    /// by one blank line per row.
    #[must_use]
    pub fn new(columns: impl IntoIterator<Item = Column>) -> Self {
        Self {
            columns: columns.into_iter().collect(),
            rows: Vec::new(),
        }
    }

    /// The number of records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether the table has no records.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Render this table as aligned human output, fitting it to `width` and
    /// painting coloured cells when `color` is [`Color::On`]. The output has
    /// a header, one line per record, and ends each line with `\n`. With no
    /// width, every column is shown without cuts. A table with no records
    /// renders to an empty string.
    ///
    /// Use one [`Terminal`](crate::Terminal) decision for several tables and
    /// join their rendered strings to build a multi-section view. Unlike
    /// [`Sink::emit`](super::Sink::emit), this method returns text only: it
    /// does not write a notice when columns are left out to fit.
    ///
    /// # Example
    ///
    /// ```
    /// use cw_app::Env;
    /// use cw_cli::{Cell, Color, Column, Format, Probe, Role, Table, Terminal};
    ///
    /// let terminal = Terminal::decide(
    ///     &Env::from_vars([("NO_COLOR", "1")]),
    ///     "notes",
    ///     Probe::terminal(Some(16)),
    ///     Some(Format::Table),
    /// );
    /// let summary = Table::new([
    ///     Column::new("ID"),
    ///     Column::new("TITLE").truncatable(),
    /// ])
    /// .row([Cell::new("1"), Cell::new("abcdefghijklmnop")]);
    /// let next = Table::new([Column::new("NEXT")])
    ///     .row([Cell::new("review").role(Role::Warn)]);
    /// let color = Color::of(terminal.color());
    /// let view = format!(
    ///     "{}{}",
    ///     summary.render(terminal.width(), color),
    ///     next.render(terminal.width(), color),
    /// );
    /// assert_eq!(view, "ID  TITLE\n1   abcdefghijk…\nNEXT\nreview\n");
    /// ```
    #[must_use]
    pub fn render(&self, width: Option<usize>, color: Color) -> String {
        self.render_with_notice(width, color).text
    }

    /// The table as aligned lines with a header, fitted to `width` when one
    /// is given, each line ending in `\n`, and the columns left out to fit.
    /// A table with no records is nothing, not a lone header: stdout stays
    /// empty for a query that matched nothing (STD-01 R16), and the line
    /// saying so is the caller's, on stderr.
    pub(crate) fn render_with_notice(&self, width: Option<usize>, color: Color) -> Rendered {
        if self.rows.is_empty() {
            return Rendered::default();
        }
        let header: Vec<(String, Role)> = self
            .columns
            .iter()
            .map(|column| (escape(&column.header).into_owned(), Role::Neutral))
            .collect();
        let body: Vec<Vec<(String, Role)>> = self.rows.iter().map(|row| self.cells(row)).collect();
        let natural = self.natural_widths(&header, &body);
        let (shown, widths, left_out) = match width {
            None => ((0..self.columns.len()).collect(), natural, Vec::new()),
            Some(limit) => self.layout(&natural, limit, &header, &body),
        };
        let mut out = String::new();
        self.push_line(&mut out, &shown, &widths, &header, false);
        for row in &body {
            self.push_line(&mut out, &shown, &widths, row, color.is_on());
        }
        Rendered {
            text: out,
            left_out: left_out
                .into_iter()
                .map(|index| self.columns[index].header.clone())
                .collect(),
        }
    }

    /// The table as one tab-separated line per record and no header.
    pub(crate) fn render_plain(&self) -> String {
        let mut out = String::new();
        for row in &self.rows {
            let cells: Vec<String> = self.cells(row).into_iter().map(|(text, _)| text).collect();
            out.push_str(&cells.join("\t"));
            out.push('\n');
        }
        out
    }

    /// A row's escaped text and role, one per column.
    fn cells(&self, row: &[Cell]) -> Vec<(String, Role)> {
        (0..self.columns.len())
            .map(|index| match row.get(index) {
                Some(cell) => (escape(cell.text()).into_owned(), cell.role),
                None => (ABSENT.to_owned(), Role::Neutral),
            })
            .collect()
    }

    /// Whether some row holds a value in column `i`. An absent cell, a
    /// missing one and one of empty text hold none: an empty-text cell is a
    /// layout cell, such as a continuation row's.
    fn has_value(&self, index: usize) -> bool {
        self.rows.iter().any(|row| {
            row.get(index)
                .and_then(|cell| cell.text.as_deref())
                .is_some_and(|text| !text.is_empty())
        })
    }

    fn natural_widths(
        &self,
        header: &[(String, Role)],
        body: &[Vec<(String, Role)>],
    ) -> Vec<usize> {
        header
            .iter()
            .enumerate()
            .map(|(index, (heading, _))| {
                body.iter()
                    .filter_map(|row| row.get(index))
                    .map(|(text, _)| text.width())
                    .fold(heading.width(), usize::max)
            })
            .collect()
    }

    /// The columns shown at terminal width `limit`, their widths, and the
    /// columns left out to fit, in table order.
    fn layout(
        &self,
        natural: &[usize],
        limit: usize,
        header: &[(String, Role)],
        body: &[Vec<(String, Role)>],
    ) -> (Vec<usize>, Vec<usize>, Vec<usize>) {
        let mut shown: Vec<usize> = (0..self.columns.len())
            .filter(|&index| self.has_value(index))
            .collect();
        if shown.is_empty() && !self.columns.is_empty() {
            // Every column is empty: keep the first, so each record still
            // has its line.
            shown.push(0);
        }
        // Optional columns in the order they go: ascending order, then
        // rightmost first.
        let mut optional: Vec<(u32, usize)> = shown
            .iter()
            .filter_map(|&index| self.columns[index].optional.map(|order| (order, index)))
            .collect();
        optional.sort_by(|left, right| left.0.cmp(&right.0).then(right.1.cmp(&left.1)));
        let mut optional = optional.into_iter().map(|(_, index)| index);
        let mut left_out = Vec::new();
        let widths = loop {
            let fitted = match self.fit(&shown, natural, limit) {
                Ok(fitted) => Some(fitted),
                // At their floors the columns take more than `limit`, but a
                // cut wide character can leave the printed lines narrower:
                // when they fit, they are kept, as before.
                Err(floors) => {
                    let lines = std::iter::once(header).chain(body.iter().map(Vec::as_slice));
                    let fits = lines.into_iter().all(|cells| {
                        let mut line = String::new();
                        self.push_line(&mut line, &shown, &floors, cells, false);
                        line.trim_end_matches('\n').width() <= limit
                    });
                    let cap = floors
                        .iter()
                        .zip(&shown)
                        .any(|(&width, &index)| width < natural[index])
                        .then_some(0);
                    fits.then_some(Fitted {
                        widths: floors,
                        cap,
                    })
                }
            };
            let too_narrow = fitted
                .as_ref()
                .is_none_or(|fitted| fitted.cap.is_some_and(|cap| cap < READABLE_WIDTH));
            if too_narrow
                && shown.len() > 1
                && let Some(next) = optional.next()
            {
                shown.retain(|&index| index != next);
                left_out.push(next);
                continue;
            }
            match fitted {
                Some(fitted) => break fitted.widths,
                None if shown.len() > 1 => {
                    if let Some(last) = shown.pop() {
                        left_out.push(last);
                    }
                }
                // The last column shown is wider than the terminal: it is
                // cut, the one case a fixed cell is.
                None => break vec![limit],
            }
        };
        left_out.sort_unstable();
        (shown, widths, left_out)
    }

    /// The widths of the `shown` columns in a line of at most `limit`
    /// columns: every truncatable column that must shrink is cut to one
    /// shared cap, raised to its floor and lowered to its natural width.
    /// When the line is wider than `limit` with every truncatable column at
    /// its floor, those widths come back as the error.
    fn fit(&self, shown: &[usize], natural: &[usize], limit: usize) -> Result<Fitted, Vec<usize>> {
        let gutters = 2 * shown.len().saturating_sub(1);
        let width_at = |index: usize, cap: usize| {
            let column = &self.columns[index];
            if column.truncate {
                cap.max(column.floor()).min(natural[index])
            } else {
                natural[index]
            }
        };
        let line_at = |cap: usize| {
            gutters
                + shown
                    .iter()
                    .map(|&index| width_at(index, cap))
                    .sum::<usize>()
        };
        let widest = shown.iter().map(|&index| natural[index]).max().unwrap_or(0);
        let widths_at = |cap: usize| shown.iter().map(|&index| width_at(index, cap)).collect();
        if line_at(widest) <= limit {
            return Ok(Fitted {
                widths: widths_at(widest),
                cap: None,
            });
        }
        if line_at(0) > limit {
            return Err(widths_at(0));
        }
        // The largest cap at which the line fits: `low` fits, `high` does
        // not.
        let (mut low, mut high) = (0, widest);
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            if line_at(mid) <= limit {
                low = mid;
            } else {
                high = mid;
            }
        }
        Ok(Fitted {
            widths: widths_at(low),
            cap: Some(low),
        })
    }

    fn push_line(
        &self,
        out: &mut String,
        shown: &[usize],
        widths: &[usize],
        cells: &[(String, Role)],
        color: bool,
    ) {
        let last = shown.len().saturating_sub(1);
        let mut line = Vec::with_capacity(shown.len());
        let mut last_non_blank = None;
        for (position, (&index, &width)) in shown.iter().zip(widths).enumerate() {
            let (text, role) = &cells[index];
            let text = truncate(text, width);
            if text.contains(|character| character != ' ') {
                last_non_blank = Some(position);
            }
            let pad = width.saturating_sub(text.width());
            line.push((index, text, *role, pad));
        }
        if let Some(end) = last_non_blank {
            for (position, (index, text, role, pad)) in line.into_iter().enumerate().take(end + 1) {
                let column = &self.columns[index];
                let shown_text = if position == end {
                    text.trim_end_matches(' ')
                } else {
                    text.as_str()
                };
                let painted = role.paint(shown_text, Color::of(color));
                match column.align {
                    Align::Right => {
                        out.extend(std::iter::repeat_n(' ', pad));
                        out.push_str(&painted);
                    }
                    Align::Left if position == end => out.push_str(&painted),
                    Align::Left => {
                        out.push_str(&painted);
                        out.extend(std::iter::repeat_n(' ', pad));
                    }
                }
                if position != end && position != last {
                    out.push_str("  ");
                }
            }
        }
        out.push('\n');
    }

    /// Add one record's row.
    pub fn push(&mut self, cells: impl IntoIterator<Item = impl Into<Cell>>) {
        self.rows.push(cells.into_iter().map(Into::into).collect());
    }

    /// The same table with one more row.
    #[must_use]
    pub fn row(mut self, cells: impl IntoIterator<Item = impl Into<Cell>>) -> Self {
        self.push(cells);
        self
    }
}

/// `text` cut to at most `width` display columns, ending in one `…` when
/// anything was cut.
///
/// The width is that of the whole text kept, which is not the sum of its
/// characters' widths. The cut falls between [`units`], and the kept part is
/// more than marks, which would be drawn on what stands before the cell. A
/// unit with an `…` of the text's own right before the cut is dropped for the
/// one added.
fn truncate(text: &str, width: usize) -> String {
    if text.width() <= width {
        return text.to_owned();
    }
    if width == 0 {
        return String::new();
    }
    // Every place `text` may be cut at, its start first.
    let mut places = vec![0];
    let mut end = 0;
    for unit in units(text) {
        end += unit.len();
        places.push(end);
    }
    let too_wide = |place: usize| text[..place].width() >= width;
    let fitting = places.partition_point(|&place| !too_wide(place));
    let mut last = fitting.saturating_sub(1);
    // In a few scripts a ligature makes a longer start narrower, so what the
    // search found is measured once more.
    while last > 0 && (too_wide(places[last]) || text[places[last - 1]..places[last]].contains('…'))
    {
        last -= 1;
    }
    let kept = &text[..places[last]];
    if kept.width() == 0 {
        return "…".to_owned();
    }
    format!("{kept}…")
}
