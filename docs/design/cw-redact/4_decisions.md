---
title: cw-redact — Decisions
owner: claude
created_date: 2026-12-19
updated_date: 2026-12-19
status: Draft
feature: cw-redact
doc_role: decisions
summary: The choices behind cw-redact - that it improves on Orbit's engine instead of porting it, how quality is measured, where the rules come from, how a live value matches, whether the wide profile is built, who owns markers and late secrets, and when Orbit switches - five of them open for the operator.
---

# cw-redact — Decisions

A draft. Every entry is a proposal. Five are marked **open**: they are the operator's, and each carries one recommendation. The rest follow from the crate's purpose or from the kit's existing rules, and are listed so that they can be overruled.

## The crate improves on Orbit's engine; it is not a port

**Status:** proposed
**Principles:** CP-5, with CP-2. A port is provable and a redesign is not, so every existing test case is kept as the proof.

### Context

`cw-sandbox` set the rule that an algorithm moves unchanged and a better behaviour waits. That rule had one copy to preserve and Orbit's goldens to prove it. Here there are three copies that disagree on which values, how short, where a value may match and which shapes ([overview, section 1](1_overview.md#1-motivation)), and the operator asked for detection near the state of the art, which no copy reaches.

### Decision

Orbit's engine is the base, because it carries the incident fixes. Three things are replaced, each for a stated need ([design, section 3](2_design.md#3-the-pipeline)): one automaton instead of a scan per value, a keyword prefilter instead of every pattern on every string, and merged spans instead of sequential replacement. Rules and encoded forms are added.

Every test case of the three projects becomes a row in one table. A row passes, or it is a difference that is listed with the reason and decided before a project switches.

The alternative was to port Orbit's module as it stands and improve it afterwards, as `cw-sandbox` does. It keeps Orbit's behaviour byte for byte, and it makes scribe and canon adopt a design whose cost grows with the number of values and whose detection is unmeasured, then change again.

### Consequences

- Orbit's output can differ in ways its tests catch: the header normalisation in `pattern.rs` is one. Each is a row.
- The crate has no behaviour that exists only because one copy had it.

## The bars are set from a measured baseline

**Status:** open · recommendation: accept
**Principles:** CP-5.

### Context

"Near the state of the art" needs a number and something to compare with. The published figures for secret scanners are each tool author's own, scored in different ways, and cannot be set side by side: CredData's README gives gitleaks an F1 of 0.33 in 2022, and the Betterleaks author reports 0.89 for its successor on the same corpus in 2026.

### Decision

Stage 0 builds one harness and runs the three existing copies, Betterleaks and Kingfisher on the same corpora. The bars in the [design, section 5.3](2_design.md#53-the-bars) are then fixed as numbers relative to the best measured tool: `strict` recall within 0.02 on provider tokens at a precision of at least 0.98 and no mask on the clean corpus; `wide` F1 within 0.05.

The margins are a proposal. The operator may want them tighter, or may want `strict` to trade some precision for recall. What is asked here is the method: no bar is accepted on a published figure.

The alternative was to adopt a rule set that is reputed to be good and call that the bar. It needs no harness, and it leaves every later rule change unmeasured.

### Consequences

- The first task produces a document and no crate.
- A rule change that lowers a bar is visible in the diff of `references/benchmark.md`.

## Provider rules are imported from Betterleaks' rule file

**Status:** open · recommendation: accept
**Principles:** CP-4, CP-7.

### Context

Orbit recognises about a dozen provider formats, scribe seven and canon fifteen. The maintained open rule sets cover hundreds, and they are where a new provider's format appears first. Kingfisher, the leading Rust scanner, takes its rules from Betterleaks, Veles and its own.

### Decision

A script converts Betterleaks' default rule file (MIT) at a pinned commit into a table checked into the crate. The crate matches with its own engine. An update is a pin bump, a regenerated table and a benchmark run, reviewed as a diff.

Two alternatives were weighed.

- **Depend on `kingfisher-scanner`.** It is a Rust crate with the rules, checksums and engine already built. It brings Vectorscan and with it a C++ toolchain, CMake and Boost in every project's build, a validation feature that must be kept off, and an engine shaped for scanning files, not for masking a line in a log sink with live values and chunk boundaries. The crate would still need its own value matching and stream code.
- **Write and maintain the rules by hand.** It is what the three copies do. It is why they cover a dozen formats.

### Consequences

- The crate carries a notice for the imported rules.
- How many rules convert and survive the clean corpus is unknown until stage 3. If most do not, this entry is reopened.
- Someone has to bump the pin. A routine for that is not designed here.

## A live value is masked wherever it appears

**Status:** open · recommendation: accept
**Principles:** CP-1. A leak is the worse failure.

### Context

Canon masks a value only as a whole token, so that an ordinary identifier containing it is left alone. Orbit and scribe mask it anywhere. Orbit masks values from 4 bytes; scribe and canon from 8.

### Decision

A value matches anywhere in the text. Ordinary text is protected by eligibility instead: a floor of 8 characters by default, the union of both ordinary-word lists, and no short run of digits. A caller may lower the floor, and Orbit passes 4 to keep its behaviour until its own switch decides otherwise.

The alternative was canon's rule. It never masks part of an identifier, and it leaves `https://host/?t=<value>&x=1` and `prefix<value>` unmasked whenever the neighbouring character is a letter or digit.

### Consequences

- Canon's behaviour changes: a value glued to a word is now masked. The words in STD-05 §R14, "never masks part of an ordinary identifier", are met by eligibility, and a reviewer may read them more strictly. If so, the standard needs a sentence, not the crate a second mode.
- A value shorter than the floor is not masked by name. It is still masked when the caller passes it explicitly.

## The wide profile is built only if stage 0 shows the need

**Status:** open · recommendation: accept
**Principles:** CP-4, CP-2.

### Context

A secret with no known prefix, a pasted password or an internal token, is found only by a generic rule plus a test for randomness. The best published test, token efficiency, needs a byte-pair vocabulary of over a megabyte and its figures are unreplicated. The observed need is scribe's transcript windows, which carry whatever the operator pasted, and Orbit's captured child output.

### Decision

Stage 0 measures how many of CredData's true credentials only a generic rule finds, and what the generic rule does to the clean corpus. `wide` is built at stage 4 if that gap is large and the damage is acceptable; otherwise it is left out and the limit is documented. It never becomes the default.

The alternative was to build it at once, since it is the piece that most separates a current scanner from the three copies. It would commit the kit to a vocabulary dependency before anyone has seen it work on this operator's text.

### Consequences

- Until stage 4, a shapeless secret that is not a live value passes through, as it does in all three copies today.
- How the vocabulary is carried, a tokenizer crate or a vendored table with a small encoder, is decided at stage 4.

## Orbit switches after Orbit 1.0.0

**Status:** open · recommendation: accept
**Principles:** CP-3.

### Context

The kit's own decision is that [Orbit keeps its own code](../cw-kit/4_decisions.md#orbit-keeps-its-own-code). `cw-sandbox` departs from it: Orbit pins that crate and switches stage by stage after 1.0.0. Orbit's redaction is called from more places than its sandbox is: `redact_all` alone is used in 84 files outside the module.

### Decision

Orbit takes the crate as the last stage, after 1.0.0, behind its existing `orbit_common::security::redaction` functions, so its callers do not change. scribe and canon switch first and are the crate's proof in use.

The alternative was to leave Orbit on its own module for good. The fixes would again have no way back to the other projects, which is the problem the crate exists to end.

### Consequences

- Until stage 5, a redaction fix in Orbit is made twice.
- Orbit's guard that forbids a local `fn redact_*` stays, and now points at the crate.

## The crate never contacts a provider

**Status:** proposed
**Principles:** CP-1.

### Decision

No validation, in any feature. Current scanners confirm a candidate by calling the provider with it, which is what makes their precision high. A redactor runs on every line a program writes; sending each candidate over the network would be the leak it exists to prevent, and would make a log sink wait on a remote service.

### Consequences

- Precision comes from keywords, checksums and the clean corpus alone, so it will sit below a validating scanner's on the same rules.

## A redactor holds no global state, and the caller owns late secrets

**Status:** proposed
**Principles:** CP-7.

### Decision

A `Redactor` is an immutable value built from what the caller passes. It reads no environment. A program that learns a secret after start-up builds a new redactor with `with_values` and swaps it in.

Orbit keeps its values in process-wide statics with a two-hour expiry and a 256-entry cap (`env.rs:10–24`). Those are Orbit's policy for a long-running host, and scribe and canon have no use for them. They stay in Orbit, around the crate.

### Consequences

- A test builds its own redactor and needs no fixture to reset shared state; Orbit's `fixture_env` path has no counterpart.
- Orbit's registry rebuilds the automaton when a secret is added. That is rare against the number of lines redacted.

## The caller supplies the marker

**Status:** proposed
**Principles:** CP-7.

### Decision

A marker is a function from a finding's label and length to text. The crate ships `[REDACTED:<label>]` as the default. Building a redactor fails when a rule matches a rendered marker, so redaction stays idempotent for any marker.

The three projects' formats are in their stored data already and are each a contract there. A single kit format would force two migrations of persisted records for no gain in safety.

### Consequences

- Orbit's rules that recognise its own markers inside a pattern (`\[REDACTED[A-Z_]*\]`) go away: findings are computed on the original text, so no rule ever sees a marker.

## Task References

None yet.
