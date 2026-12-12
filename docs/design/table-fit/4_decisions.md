---
title: Table fit — Decisions
owner: claude
created_date: 2026-11-29
updated_date: 2026-12-11
status: Accepted
feature: table-fit
doc_role: decisions
summary: Why cut columns share one cap, why optional columns go at a readable width, and why an empty column is left out only on a terminal.
---

# Table fit — Decisions

The operator approved the first, second and last entries with the first version of the [design](2_design.md) on 2026-11-29. A review changed one number in the second and added the third and fourth, and the operator approved those changes on 2026-11-29. All are built.

## Cut columns share one cap

**Recorded:** 2026-11 · approved, built
**Code anchors:** `crates/cw-cli/src/output/table.rs::Table::fit`

### Context

Shrinking first to last made the leftmost prose column pay for the whole shortfall. In the list that showed it, the leftmost was the one a reader came for.

### Decision

Every cut column is cut to the same cap. The alternatives were a weight per column, which every table would then have to choose, and shrinking the widest column alone, which is the same rule until two columns are level.

### Consequences

- No table needs to say which prose column matters more.
- Cost: a program cannot give one prose column more room than another. It can only mark the lesser one optional.

## Optional columns go when prose stops being readable

**Recorded:** 2026-11 · approved at 24 columns, then at 20 after review, built

### Context

With only a floor of eight columns, a table keeps every column until its prose is cut to eight characters. Nobody reads a title at eight characters.

### Decision

Optional columns are left out while the cap is below 20 columns, the room the one shipped table that already does this reserves for its prose. The first version said 24. The alternative was to leave them out only when the line cannot fit at the floor, which keeps columns a reader did not need and cuts the one they did.

### Consequences

- A narrow terminal shows fewer columns with readable prose.
- Cost: 20 is a chosen constant, and the columns a list shows now depend on the terminal's width. The stderr notice says which were left out.

## A program states the order optional columns go in

**Recorded:** 2026-11 · changed after review, approved by the operator on 2026-11-29, built

### Context

The first version left optional columns out rightmost first. Three tables showed the fault on review: in each, the rightmost columns were the ones a reader came for, and one of them already shipped a different order that the rule would have reversed.

### Decision

`Column::optional(order)` takes the order. Columns go in ascending order, and position breaks a tie. The alternative was to keep rightmost first and reorder each such table so its least important columns are last, which changes layouts for the kit's convenience.

### Consequences

- A table keeps the column order that reads best and still loses the right columns first.
- Cost: every optional column carries a number the program has to choose.

## A table never runs past the terminal

**Recorded:** 2026-11 · changed after review, approved by the operator on 2026-11-29, built

### Context

The first version let a table of fixed columns wider than the terminal run past it. The standard the kit's programs follow says no row wraps, and one shipped table already holds that at every width.

### Decision

After empty-column filtering and optional-column removal (either of which can drop the first original column when it has no values or is marked optional), a table leaves out remaining columns from the right until it fits, and names them. The first remaining column stays, and is cut only when it alone is wider than the terminal. The alternative was to let the row run past the width, which is the wrapping the rule exists to stop.

### Consequences

- No width wraps a row.
- Cost: on a very narrow terminal a reader loses columns the program did not mark optional, and below the first remaining column's width its cells are cut.

## An empty column is left out only when a width is known

**Recorded:** 2026-11 · approved, built

### Context

A column that is `-` in every row takes room from the prose columns and tells the reader nothing. Leaving it out of piped output would move every later field for a script that counts them.

### Decision

A table with a known width first filters out every column absent in every row (including the first original column when another column holds a value), except when every column is absent, in which case it retains the first column so each record still renders a line. A table with no width, and tab-separated output, keep every column. The alternative was a per-column switch, which every table would have to set and which no table so far needs.

### Consequences

- Terminal tables are narrower, and piped output keeps one shape.
- Cost: a reader on a terminal cannot tell an empty column from one the program does not have, unless every column is empty, in which case the first column stays: a record whose cell is absent or missing shows `-`, and one whose cell is empty text is a blank line. The detail command and the JSON show the field.
