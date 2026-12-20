---
title: cw-redact — Decisions
owner: claude
created_date: 2026-12-19
updated_date: 2026-12-20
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

Canon masks a named value only as a whole token (`redact.rs:154–157, 174–197` at `5b9291cb19`): an occurrence is skipped only when a word character touches it on a side where the value's own touching character is also a word character, a word character being alphanumeric or `_`. That predicate — not a general identifier boundary — is the whole glue test: an ordinary identifier containing the value is left alone only insofar as the touching character satisfies it, as in `prefix<value>` and `my_<value>_id`, where the touching letters and `_` are word characters and the value's touching characters are too. A neighbour outside the predicate does not glue even inside an identifier: a combining mark (U+0301) directly before the value continues a Rust identifier but is neither alphanumeric nor `_`, so canon masks the value there (`a` + U+0301 + `<value>`). A value delimited on both sides is likewise still masked (`https://host/?t=<value>&x=1`, where `=` and `&` are not word characters). Orbit (`redaction/env.rs:485–498` at `bfd9364f64`) and scribe (`redact.rs:93, 110–118` at `7b528fd1e0`) mask it anywhere. Their eligibility rules also differ in unit, trimming and exclusion lists: Orbit masks from **4 UTF-8 bytes after trimming** with 11 ordinary words and `< 12` ASCII digits excluded; scribe masks from **8 characters without trimming** with no ordinary words and no digit exclusion; canon masks from **8 characters without trimming** with 14 ordinary words and no digit exclusion.

[STD-05@3 §R14](../../standards/STD-05-security-boundaries/STD-05.md) carries two distinct negative clauses:

1. *Ordinary word* (from F2026-08-081): redaction "never masks an ordinary word because a secret-named variable happens to hold it".
2. *Ordinary identifier* (from ORB-12084, originally about unanchored credential-shape patterns): redaction "never masks part of an ordinary identifier".

### Decision

A named value matches anywhere in the text, filtered by eligibility: a floor of **8 Unicode scalar values** (`chars().count()`) by default after trimming, the disjoint 25-word union of Orbit's 11 and canon's 14 ordinary words (matched case-insensitively after trimming), and no run of fewer than 12 ASCII decimal digits. A caller may lower the character floor; Orbit passes `min_chars = 4` as a deliberate migration change, not exact compatibility, because its existing floor counts UTF-8 bytes and its existing word list omits canon's 14 words. All resulting differences are listed in [C2](2_design.md#c2-named-value-eligibility-parity-cases).

The alternative was canon's whole-token rule. It does not mask a value where canon's predicate glues it: a value glued to a word character (alphanumeric or `_`) on a side where its own touching character is also a word character stays unmasked, as in `prefix<value>`. That preservation covers only the predicate, not every identifier continuation: a combining mark (U+0301) directly before the value continues a Rust identifier but is not a word character, so canon masks there. A delimited value is still masked, as in `https://host/?t=<value>&x=1`, where `=` and `&` break the glue on both sides. Matching anywhere masks all of these cases.

**Interaction with STD-05@3 §R14.** Eligibility filters candidate values globally and does **not** inspect the surrounding text at a match site:

- *Ordinary-word clause:* addressed as a best-effort global filter (`min_chars`, the 25-word union, and `< 12` ASCII digits). An unlisted ordinary word held in a secret-named variable can still pass eligibility and be masked.
- *Ordinary-identifier clause:* **not satisfied by eligibility for named values.** When an eligible named value occurs as a substring inside an ordinary identifier (`prefix<value>`, `my_<value>_id`), matching anywhere masks part of that identifier. Shape rules satisfy this clause through anchoring and whole-token checks; named live values do not.

Before stage 1 (or any reviewer) treats STD-05@3 §R14's ordinary-identifier clause as met for named values, the operator must choose one resolution:

1. **Keep substring matching (recommended):** amend STD-05 §R14 in canon to state that the ordinary-identifier clause governs shape rules and does not require whole-token boundaries for eligible live secret values — or record an explicit `[[adopt.deviation]]` citing `STD-05@3 §R14` in `canon.toml` (and in each adopting repository that takes substring matching, notably canon).
2. **Enforce the literal clause on named values:** require whole-token boundaries for named values, accepting that a value glued by a canon word character to an identifier, as in `prefix<value>`, remains unmasked. A delimited value such as `https://host/?t=<value>&x=1` is still masked under that rule, because `=` and `&` are not word characters. Canon's current predicate alone would not enforce the literal clause: it still masks the U+0301 combining-mark case above, where the identifier continues outside alphanumeric or `_`.

### Consequences

- Canon's behaviour changes: a value glued to a word is now masked. Scribe and canon also gain trimming and `< 12`-digit exclusion, and scribe gains the 25-word union (10 of canon's words are 8+ characters).
- Orbit's behaviour changes at stage 5: passing `min_chars = 4` switches from UTF-8 bytes to characters (rejecting trimmed 1–3-character values of ≥ 4 UTF-8 bytes unless registered explicitly) and adopts the 25-word union (sparing canon's 14 words).
- Eligibility does **not** establish that a surrounding identifier is ordinary and does **not** satisfy STD-05@3 §R14's ordinary-identifier clause. No implementation may treat that clause as met until the operator records either a canon amendment or an `[[adopt.deviation]]` entry (or selects whole-token matching instead).
- A value shorter than the floor, on the 25-word list, or a run of fewer than 12 ASCII digits is not masked by name. It is still masked when the caller passes it explicitly.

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

A marker is a function from a finding's label and length to text. The crate ships `[REDACTED:<label>]` as the default, which ignores length. Building a redactor fails when a sampled rendered marker matches a rule — alone, inside a context form a context rule fires in, or rendered again at its own length — but no finite build-time scan proves an arbitrary callback clean at every length, label and neighbourhood. An isolated marker scan in particular proves nothing: a marker that matches nothing alone can still be captured by a header, assignment, JSON-property, query or URL-password rule once the surrounding text is present, and a callback that varies with length need not render the same marker twice.

Redaction is therefore idempotent only under the two conditions in [design, section 3.7](2_design.md#37-markers): nothing is found in redacted text, marker and neighbours included, and each marker is a fixed point when rendered again at its own length. The draft no longer claims idempotence for any marker. A callback outside the conditions can re-mask its own output on the second pass, return under a different label, or churn between lengths without settling; meeting the conditions for every label and length the caller will render is the caller's obligation, with the builder's sampled check as the crate's guard against the common violations.

The three projects' formats are in their stored data already and are each a contract there. A single kit format would force two migrations of persisted records for no gain in safety.

### Consequences

- Orbit's rules that recognise its own markers inside a pattern (`\[REDACTED[A-Z_]*\]`) go away: findings are computed on the original text, so no rule ever sees a marker.
- A caller whose callback varies with length must keep it a fixed point at its own output length: a marker that prints the length it was given is refused at build, and would churn if it were accepted. A caller that adds value names later through `with_values` gets the same sampled check for the new labels.

## Task References

Stage 0 was measured under ORB-39124 and reconciled under ORB-39384; the record is [references/benchmark.md](references/benchmark.md).
