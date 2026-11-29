---
title: Table fit — Design
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Accepted
feature: table-fit
doc_role: design
summary: How a cw-cli table shares width between prose columns, drops optional columns, leaves out empty ones, and how the kit wraps text.
---

# Table fit — Design

This document describes four additions to `cw-cli`. The operator approved them on 2026-11-29 and none is built yet. They change only what a table looks like on a terminal: with no width nothing is cut, dropped or left out, and tab-separated and JSON output are untouched. The reasons are in the [overview](1_overview.md).

## 1. Sharing the shortfall

Today `Table::fit` walks the truncatable columns first to last and takes the whole excess from the first one it can.

Proposed: every cut column is cut to one cap. The cap is the largest width at which the line fits, counting each truncatable column as the smaller of its natural width and the cap. A truncatable column narrower than the cap is not cut. The floor stays what it is today: eight columns, or the header's width when that is wider.

Two prose columns of natural width 120 and 55 with 70 columns to share:

| | First | Second |
| --- | --- | --- |
| Today | 15 | 55 |
| Proposed | 35 | 35 |

A table with one truncatable column fits exactly as it does today.

## 2. Optional columns

`Column::optional()` marks a column the program can leave out. It combines with `right()` and `truncatable()`.

- **When.** After the cap is found, if it is below the readable width of 24 columns and it cuts some column, the rightmost optional column is left out and the cap is found again. This repeats until the cap reaches the readable width, nothing is cut, or no optional column is left.
- **The same when the line cannot fit at all:** optional columns go, rightmost first, before the line is allowed to run past the width.
- **The reader is told.** The sink writes one stderr notice naming the columns left out: `left out to fit the terminal: TOPICS, ROUTE`. Stdout carries the table only.
- **Mark only a column shown elsewhere,** in a detail command or the JSON, as with a truncatable column.

## 3. Empty columns

When a width is known, a column whose cell is absent in every row is not rendered, header included. No notice is written, because the column carried nothing.

With no width, which is a table sent through a pipe with `--format table`, every column is rendered, so the shape of piped output never depends on the records. Tab-separated output keeps every field in every case.

## 4. Wrapping text

A public function wraps text for a detail view: `wrap(text, width, indent)`.

- **Breaks at whitespace** so that no line is wider than `width`, measured in display columns.
- **Indents every line after the first** by `indent` columns, so a wrapped value stays under its own start.
- **Keeps the text's own line breaks.**
- **Breaks a word only when the word alone is wider than the line.**
- **With no width it returns the text unchanged.**

A program calls it on the text it passes to `Sink::emit_text`.

## 5. Compatibility

- **Kit API:** additive. `Column::optional()` and `wrap` are new. No signature changes.
- **Terminal tables:** a table with two or more truncatable columns gets different column widths. A table with an all-absent column loses that column.
- **Everything else:** tab-separated output, JSON, and tables with no known width are byte-identical.
- **Programs:** each sees the change when it moves its kit pin, and regenerates its terminal fixtures then.

## 6. Verification

- **Sharing:** at a pinned width, two truncatable columns end at the same width, and a column narrower than the cap is whole.
- **One truncatable column:** the rendering is byte-identical to the current one at several widths.
- **Optional columns:** at a width where the cap falls below 24, the rightmost optional column is absent and the notice names it. At a wider width it is present and there is no notice.
- **Empty columns:** absent with a width, present without one, present in tab-separated output.
- **Wrap:** no line wider than the width, the indent on every later line, a long word broken, the text unchanged with no width.

## 7. Concerns & Honest Limitations

- **The readable width is a chosen number.** Twenty-four columns is three times the floor and about four words. It is one constant in the kit, and a table that reads badly at it is the evidence for changing it.
- **A program cannot rank two prose columns.** They share equally. A program that wants one to win marks the other optional.
- **A terminal table's shape depends on its records.** An empty column appears when one row gains a value. Scripts read the tab-separated or JSON form, which never changes shape.
- **A table of only fixed columns wider than the terminal still runs past it,** once every optional column is gone. That is today's behaviour.
