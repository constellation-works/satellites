---
title: Table fit — Decisions
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Draft
feature: table-fit
doc_role: decisions
summary: Why cut columns share one cap, why optional columns go at a readable width, and why an empty column is left out only on a terminal.
---

# Table fit — Decisions

Every entry is proposed with the [design](2_design.md) and takes effect only when the operator approves it.

## Cut columns share one cap

**Recorded:** 2026-11 · proposal, not built
**Code anchors:** `crates/cw-cli/src/output/table.rs::Table::fit`

### Context

Shrinking first to last made the leftmost prose column pay for the whole shortfall. In the list that showed it, the leftmost was the one a reader came for.

### Decision

Every cut column is cut to the same cap. The alternatives were a weight per column, which every table would then have to choose, and shrinking the widest column alone, which is the same rule until two columns are level.

### Consequences

- No table needs to say which prose column matters more.
- Cost: a program cannot give one prose column more room than another. It can only mark the lesser one optional.

## Optional columns go when prose stops being readable

**Recorded:** 2026-11 · proposal, not built

### Context

With only a floor of eight columns, a table keeps every column until its prose is cut to eight characters. Nobody reads a title at eight characters.

### Decision

Optional columns are left out, rightmost first, while the cap is below 24 columns. The alternative was to leave them out only when the line cannot fit at the floor, which keeps columns a reader did not need and cuts the one they did.

### Consequences

- A narrow terminal shows fewer columns with readable prose.
- Cost: 24 is a chosen constant, and the columns a list shows now depend on the terminal's width. The stderr notice says which were left out.

## An empty column is left out only when a width is known

**Recorded:** 2026-11 · proposal, not built

### Context

A column that is `-` in every row takes room from the prose columns and tells the reader nothing. Leaving it out of piped output would move every later field for a script that counts them.

### Decision

A table with a known width leaves out a column absent in every row. A table with no width, and tab-separated output, keep every column. The alternative was a per-column switch, which every table would have to set and which no table so far needs.

### Consequences

- Terminal tables are narrower, and piped output keeps one shape.
- Cost: a reader on a terminal cannot tell an empty column from one the program does not have. The detail command and the JSON show the field.
