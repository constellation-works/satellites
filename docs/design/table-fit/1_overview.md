---
title: Table fit — Overview
owner: claude
created_date: 2026-11-29
updated_date: 2026-11-29
status: Draft
feature: table-fit
doc_role: overview
stage: idea
next: The operator settles the three points changed after review; then build the additions in `cw-cli`.
summary: The cw-cli table shares a narrow terminal fairly between prose columns, drops optional columns, leaves out empty ones, and the kit gains a text wrapper.
---

# Table fit — Overview

The operator approved a first version of this design on 2026-11-29. A review found three points to change ([design](2_design.md)). The operator approved the first, the stated drop order, on 2026-11-29; the other two wait. Nothing is built yet. `cw-cli` already fits a table to the terminal by cutting the columns a program marks truncatable. This adds the three fit rules it lacks and one text helper, so every command line built on the kit gets them at once. The [design](2_design.md) holds the rules and the [decisions](4_decisions.md) the choices behind them.

## 1. Motivation

Seen on 2026-11-29 in a command line built on the kit, on a 140-column terminal:

| Observed | Cause in the kit |
| --- | --- |
| A list with two prose columns cut the first to 7 characters while the second kept 55, most of them a `-` | `Table::fit` shrinks truncatable columns first to last, so the first gives up everything before the second gives up anything |
| A list cut its title to 14 characters while a column of comma-joined labels beside it took up to 73 | A program can mark a column truncatable or not. It cannot say a column may be left out when room is short |
| A list spent four columns on values that were `-` in most or all rows | An all-absent column is rendered like any other |
| A detail view printed a long value as one line, and the terminal broke it in the middle of a word | The kit has no text wrapping. A second command line built on the kit carries its own copy of one |

## 2. Core Concepts

- **Truncatable column.** A prose column a program allows to be cut with `…`. Exists today.
- **Optional column.** New. A column a program allows to be left out when the terminal is narrow, because a detail command or the JSON shows it. The program states the order they go in.
- **Cap.** New. The one width every cut column is cut to, so the shortfall is shared.
- **Readable width.** New. The width below which a cut prose column is not worth reading. When the cap falls below it, optional columns go first.

## 3. At a Glance

| Concern | File |
| --- | --- |
| Fit, optional columns, empty columns | [`crates/cw-cli/src/output/table.rs`](../../../crates/cw-cli/src/output/table.rs) |
| The stderr notice naming dropped columns | [`crates/cw-cli/src/output/mod.rs`](../../../crates/cw-cli/src/output/mod.rs) |
| Text wrapping | a new module under `crates/cw-cli/src/output/` |

## 4. Who takes it

Each program pins a kit revision and takes these rules when it moves the pin. The terminal tables of a program with one truncatable column per table and no all-absent columns do not change.
