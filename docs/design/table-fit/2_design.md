---
title: Table fit — Design
owner: claude
created_date: 2026-11-29
updated_date: 2026-12-11
status: Accepted
feature: table-fit
doc_role: design
summary: How a cw-cli table shares width between prose columns, drops optional columns in a stated order, leaves out empty ones, never wraps, and how the kit wraps text.
---

# Table fit — Design

This document describes four additions to `cw-cli`. All four, and the text wrapper, are built: `Table::fit`, `Column::optional` and the left-out columns in [`table.rs`](../../../crates/cw-cli/src/output/table.rs), the notice in the sink ([`mod.rs`](../../../crates/cw-cli/src/output/mod.rs)), `wrap` in [`wrap.rs`](../../../crates/cw-cli/src/output/wrap.rs), and the cases of section 7 in [`tests/table_fit.rs`](../../../crates/cw-cli/tests/table_fit.rs). They change only what a table looks like on a terminal: with no width nothing is cut, dropped or left out, and tab-separated and JSON output are untouched. The reasons are in the [overview](1_overview.md).

The operator approved a first version on 2026-11-29. A review then found three points that version got wrong or left open: the drop order (section 2), the readable width (section 2) and the last resort (section 4). All three are marked, and the operator approved them on 2026-11-29. No table is reordered to control what it loses. The rest is the approved design with its open wording closed.

## 1. Sharing the shortfall

Before this change, `Table::fit` walked the truncatable columns first to last and took the whole excess from the first one it could.

Every cut column is cut to one cap instead. The cap is the largest width at which the line fits, counting each truncatable column as the smaller of its natural width and the cap. A truncatable column narrower than the cap is not cut.

Each truncatable column keeps its floor: eight columns, or its header's width when that is wider. A column's width is therefore `cap`, raised to its floor and lowered to its natural width. A column whose header is `FIRST PROMPT` never goes below twelve.

Two prose columns of natural width 120 and 55 with 70 columns to share:

| | First | Second |
| --- | --- | --- |
| Before | 15 | 55 |
| Now | 35 | 35 |

A table with one truncatable column fits exactly as it did before this change.

## 2. Optional columns

`Column::optional(order)` marks a column the program can leave out, and says when: columns are left out in ascending `order`, and two with the same `order` go rightmost first. It combines with `right()` and `truncatable()`. *Changed after review and approved by the operator on 2026-11-29: the first version dropped rightmost first with no stated order, which put a table's column order in charge of what a reader loses.*

- **When.** After the cap is found, if it is below the readable width and it cuts some column, the next optional column is left out and the cap is found again. This repeats until the cap reaches the readable width, nothing is cut, or no optional column is left.
- **The readable width is 20 columns.** *Changed after review and approved by the operator on 2026-11-29: the first version said 24. Twenty is what the one shipped table that already does this reserves for its prose.*
- **The same when the line cannot fit at all:** optional columns go, in order, before anything in section 4 happens.
- **Applies to any marked column:** optional-column removal runs after empty-column filtering and does not exempt the first original column if it is marked optional. The last column shown always stays, optional or not, so each record still has its text; when it alone is wider than the terminal, it is cut as section 4 says.
- **The reader is told, unless stdout is latched shut.** On the fitted-table path only, the sink writes one stderr notice naming the columns left out, in table order, left to right: `left out to fit the terminal: TOPICS, ROUTE`. It does so only while stdout is still open after the table write; if the latch was already shut, or that write shuts it, no notice is written. Stdout carries the table only. Tab-separated and JSON output are not fitted, keep every field and never carry this notice.
- **Mark only a column shown elsewhere,** in a detail command or the JSON.

## 3. Empty columns

When a width is known, empty-column filtering runs first (before optional-column processing and section 4): any column with no value in any row—including the first original column when another column holds a value—is not rendered, header included. No notice is written, because the column carried nothing.

- **When every column is absent,** the first column is retained (with no notice) so each record still renders a line under its header. A record whose cell is `Cell::absent()`, or has no cell, shows `-`; a record whose cell is empty text shows a blank line.
- **A cell has no value when it is `Cell::absent()`,** or when its text is empty. An empty-text cell is a layout cell: a continuation row has one in every column but its own, and it must not keep a column alive.
- **A cell built with `Cell::new("-")` has a value.** The kit does not guess that a dash means absent. A program hands the kit `Cell::absent()` for an absent value.

With no width, which is a table sent through a pipe with `--format table`, every column is rendered, so the shape of piped output never depends on the records. Tab-separated output keeps every field in every case.

## 4. Never wrapping

*Changed after review and approved by the operator on 2026-11-29: the first version let a table of fixed columns run past the terminal.*

When the line is still wider than the terminal after empty-column filtering, every optional column is gone, and every truncatable column is at its floor, the table leaves out further remaining columns from the right until it fits, and the same notice names them too, under the latch condition in section 2. The first remaining column—which may be a later original column if the first original column was empty across every row or marked optional—is never left out by this fallback. If that first remaining column alone is wider than the terminal, it is cut with `…` like a truncatable column.

A line is measured as printed: when a cut wide character leaves the lines at the floors no wider than the terminal, though the floors add up to more, they are kept, as the kit did before.

No fixed cell is cut while two or more columns remain. A program that wants a different column to survive a very narrow terminal marks the others optional with an order.

## 5. Wrapping text

A public function wraps text for a detail view: `wrap(text, width, indent)`.

- **Every line has `width - indent` columns for text,** the first included. The caller has already written `indent` columns on the first line, a label for instance. Each later line starts with `indent` spaces.
- **Breaks at whitespace,** and keeps the text's own line breaks. A tab is whitespace.
- **Breaks a word only when the word alone is wider than the line.**
- **Measures what will be printed.** Width is counted in display columns on the escaped form of the text, the form the sink writes. `wrap` returns unescaped text, and the sink escapes it as it does today, whether it goes through `emit_text` or `emit_text_spans`.
- **Returns the text unchanged** when there is no width, or when `width - indent` is under eight columns.

## 6. Compatibility

- **Kit API:** additive. `Column::optional(order)` and `wrap` are new. No signature changes.
- **Terminal tables:** a table with two or more truncatable columns gets different column widths. A table with a column of no values loses that column. A table wider than the terminal loses columns from the right, where it ran past the width before.
- **Everything else:** tab-separated output, JSON, and tables with no known width are byte-identical.
- **Programs:** each sees the change when it moves its kit pin, and regenerates its terminal fixtures then.

## 7. Verification

- **Sharing:** at a pinned width, two truncatable columns end at the same width, a column narrower than the cap is whole, and a column with a wide header stays at its header's width.
- **One truncatable column:** where the table fits, the rendering is byte-identical to the current one at several widths.
- **Optional columns:** below the readable width, columns go in ascending order whatever their position, and, with stdout open, the notice names them in table order. At a wider width they are present and there is no notice. With stdout latched shut the table is still fitted but no notice is written (`tests/closed_stdout.rs`).
- **Empty columns:** a column of absent and empty-text cells (including the first column when another holds a value) is left out with a width and present without one; when every column is absent, the first stays with a width; a column holding one `Cell::new("-")` stays.
- **Never wrapping:** at every width from 1 to 200, no line of a table is wider than the width; when the first original column is marked optional or empty, optional removal can drop it and the right-edge fallback keeps (and cuts if too wide) the first remaining column.
- **Wrap:** no printed line wider than the width with the indent counted, the indent on every later line, a long word broken, and the text unchanged with no width or under eight columns of room.

## 8. Concerns & Honest Limitations

- **The readable width is a chosen number.** It is one constant in the kit, and a table that reads badly at it is the evidence for changing it.
- **A program cannot rank two prose columns.** They share equally. A program that wants one to win marks the other optional.
- **A terminal table's shape depends on its records and its width.** An empty column appears when one row gains a value, and a narrow terminal shows fewer columns. Scripts read the tab-separated or JSON form, which never changes shape.
- **Below the width its first remaining column needs, a table cuts an identifier.** That is the one case where a fixed cell is cut. The standard asks both that no row wraps and that no fixed cell is cut, and at that width only one can hold.
