---
title: cw-redact — Decisions
owner: claude
created_date: 2026-12-19
updated_date: 2026-12-29
status: Accepted
feature: cw-redact
doc_role: decisions
summary: Approved decisions on detection quality, provider rules, live values, profiles, markers and adoption order.
---

# cw-redact — Decisions

The operator approved the design and settled the five outstanding decisions on 2026-12-28. The operator separately approved the upstream STD-05 §R14 amendment and the two local deviations below.

## The crate improves on Orbit's engine; it is not a port

**Status:** accepted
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

**Status:** accepted
**Principles:** CP-5.

### Context

"Near the state of the art" needs a number and something to compare with. The published figures for secret scanners are each tool author's own, scored in different ways, and cannot be set side by side: CredData's README gives gitleaks an F1 of 0.33 in 2022, and the Betterleaks author reports 0.89 for its successor on the same corpus in 2026.

### Decision

Use the [stage 0 measurements](references/benchmark.md) and the margins in [section 5.3](2_design.md#53-the-bars). The candidate must also do at least as well as the best of Orbit, scribe and canon on each bar, with one [stage 3 speed exception](#stage-3-keeps-the-existing-rules). Orbit detected 235 of 474 provider tokens, ahead of both reference scanners. The 0.02 margin alone would allow 226 detections. B4 requires at least 235.

Measure B3 and B4 on the **same strict configuration**. Keep the copies’ rules and test additional provider patterns with their context, boundaries and counterexamples. Score the combined findings with checksum filters off on C1. Count a labelled row once even when rules overlap. B3 requires at least one true positive and at least 49 true positives for every false positive **overall**. B4 counts true positives on the provider subset only. For example, 235 total true positives, all on that subset, permit at most four false positives. The zero-damage check on C3 is separate.

No baseline run met both bars. [Stage 3](references/benchmark.md#stage-3-rule-trials) counted overlaps and tested both bars on the same configurations. Neither trial met both. Both thresholds stand.

The alternative was to adopt a rule set that is reputed to be good and call that the bar. It needs no harness, and it leaves every later rule change unmeasured.

### Consequences

- Stage 0 provides the comparison data. The proposed figures at the end of its report predate the additional floor.
- A rule change that lowers a bar is visible in the diff of `references/benchmark.md`.

## Stage 3 keeps the existing rules

**Status:** accepted on 2026-12-29. Supersedes the 2026-12-28 plan to import Betterleaks provider rules.
**Principles:** CP-4, CP-7.

### Context

The original plan would have converted Betterleaks' default rules at a pinned commit into a table alongside the three copies' own rules. The [two trials](references/benchmark.md#stage-3-rule-trials) tested whether the extra coverage could meet the precision requirement.

At the provider floor, the first trial reached only 83.11% precision. In the second, six rules selected on 225 repositories added nine provider hits there and none on the other 112. The combined result cleared B4 with 248 of 474 provider hits, but precision reached only 73.42%. At 2,221 true hits B3 allows 45 false hits. The rules outside the two families being tuned already produced 705.

### Decision

End the search. Keep the rules shipped in stages 1 and 2. Import no Betterleaks rules and do no further tuning. Neither a precision gain on its own nor provider recall on its own qualifies a configuration.

The operator accepted the measured B7 result as an exception to the best-copy floor on 2026-12-29. With 20 live values on a1, the median time per log was 229.6 µs for `cw-redact`, 336.7 µs for Orbit, 110.7 µs for scribe and 95.0 µs for canon. This closes stage 3 without further speed work. The exception leaves B3 and B4 unchanged.

### Consequences

- The crate gains no imported table, update script or new dependency.
- The [speed measurement](references/benchmark.md#stage-3-speed) covers the landed code. It cannot offset a missed quality target.
- No adopter switches as part of this decision. A wider profile still requires a separate decision.

## A live value is masked wherever it appears

**Status:** accepted
**Principles:** CP-1. A leak is the worse failure.

### Context

Canon masks a named value only as a whole token (`redact.rs:154–157, 174–197` at `5b9291cb19`): an occurrence is skipped only when a word character touches it on a side where the value's own touching character is also a word character, a word character being alphanumeric or `_`. That predicate — not a general identifier boundary — is the whole glue test: an ordinary identifier containing the value is left alone only insofar as the touching character satisfies it, as in `prefix<value>` and `my_<value>_id`, where the touching letters and `_` are word characters and the value's touching characters are too. A neighbour outside the predicate does not glue even inside an identifier: a combining mark (U+0301) directly before the value continues a Rust identifier but is neither alphanumeric nor `_`, so canon masks the value there (`a` + U+0301 + `<value>`). A value delimited on both sides is likewise still masked (`https://host/?t=<value>&x=1`, where `=` and `&` are not word characters). Orbit (`redaction/env.rs:485–498` at `bfd9364f64`) and scribe (`redact.rs:93, 110–118` at `7b528fd1e0`) mask it anywhere. Their eligibility rules also differ in unit, trimming and exclusion lists: Orbit masks from **4 UTF-8 bytes after trimming** with 11 ordinary words and `< 12` ASCII digits excluded; scribe masks from **8 characters without trimming** with no ordinary words and no digit exclusion; canon masks from **8 characters without trimming** with 14 ordinary words and no digit exclusion.

[STD-05@3 §R14](../../standards/STD-05-security-boundaries/STD-05.md) carries two distinct negative clauses:

1. *Ordinary word* (from F2026-08-081): redaction "never masks an ordinary word because a secret-named variable happens to hold it".
2. *Ordinary identifier* (from ORB-12084, originally about unanchored credential-shape patterns): redaction "never masks part of an ordinary identifier".

### Decision

A named value matches anywhere in the text, filtered by eligibility: a floor of **8 Unicode scalar values** (`chars().count()`) by default after trimming, the disjoint 25-word union of Orbit's 11 and canon's 14 ordinary words (matched case-insensitively after trimming), and no run of fewer than 12 ASCII decimal digits. A caller may lower the character floor; Orbit passes `min_chars = 4` as a deliberate migration change, not exact compatibility, because its existing floor counts UTF-8 bytes and its existing word list omits canon's 14 words. All resulting differences are listed in [C2](2_design.md#c2-named-value-eligibility-parity-cases).

The alternative was canon's whole-token rule. It does not mask a value where canon's predicate glues it: a value glued to a word character (alphanumeric or `_`) on a side where its own touching character is also a word character stays unmasked, as in `prefix<value>`. That preservation covers only the predicate, not every identifier continuation: a combining mark (U+0301) directly before the value continues a Rust identifier but is not a word character, so canon masks there. A delimited value is still masked, as in `https://host/?t=<value>&x=1`, where `=` and `&` break the glue on both sides. Matching anywhere masks all of these cases.

### Two deviations from STD-05@3 §R14

The operator approved these two exceptions on 2026-12-28. Both apply only to `cw-redact` and are listed in [canon.toml](../../../canon.toml). Credential-shape rules still have to respect identifier boundaries.

**Ordinary identifiers.** Mask an eligible live value even inside an identifier such as `my_<value>_id`. Requiring a boundary could expose a secret concatenated with other text. This exception ends when this repository syncs [STD-05 v5](https://github.com/constellation-works/constellation-hub/commit/eff7c8b55af01617f1c460001053064ebcb80030), which distinguishes live values from credential shapes. Remove the identifier waiver in that sync. The repository still adopts v3.

**Ordinary words.** A secret-named variable may contain an ordinary word that passes the character and digit checks and falls outside the 25 excluded words. Mask it wherever it occurs. A leak is worse than losing an ordinary word in the output. The fixed list cannot guarantee that every ordinary word survives. This exception remains necessary under v5. The stage 3 trials measured shapes on C1. They supplied no new clean-corpus evidence about ordinary live values, so this review remains open. The exception leaves the quality thresholds unchanged.

### Consequences

- Canon's behaviour changes: a value glued to a word is now masked. Scribe and canon also gain trimming and `< 12`-digit exclusion, and scribe gains the 25-word union (10 of canon's words are 8+ characters).
- Orbit's behaviour changes at stage 5: passing `min_chars = 4` switches from UTF-8 bytes to characters (rejecting trimmed 1–3-character values of ≥ 4 UTF-8 bytes unless registered explicitly) and adopts the 25-word union (sparing canon's 14 words).
- Reviewers check both exceptions against their scopes during stage 1 and each adoption review.
- A value shorter than the floor, on the 25-word list, or a run of fewer than 12 ASCII digits is not masked by name. It is still masked when the caller passes it explicitly.

## The wide profile waits until after stage 3

**Status:** accepted
**Principles:** CP-4, CP-2.

### Context

A secret with no known prefix, a pasted password or an internal token, is found only by a generic rule plus a test for randomness. The best published test, token efficiency, needs a byte-pair vocabulary of over a megabyte and its figures are unreplicated. The observed need is scribe's transcript windows, which carry whatever the operator pasted, and Orbit's captured child output.

### Decision

Build only `strict` in stages 1–3. After those stages, review the remaining misses and damage to clean text with the operator before deciding whether to build `wide`. It never becomes the default.

The alternative was to build it at once, since it is the piece that most separates a current scanner from the three copies. It would commit the kit to a vocabulary dependency before anyone has seen it work on this operator's text.

### Consequences

- Until stage 4, a shapeless secret that is not a live value passes through, as it does in all three copies today.
- How the vocabulary is carried, a tokenizer crate or a vendored table with a small encoder, is decided at stage 4.

## Orbit switches after Orbit 1.0.0

**Status:** accepted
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

**Status:** accepted
**Principles:** CP-1.

### Decision

No validation, in any feature. Current scanners confirm a candidate by calling the provider with it, which is what makes their precision high. A redactor runs on every line a program writes; sending each candidate over the network would be the leak it exists to prevent, and would make a log sink wait on a remote service.

### Consequences

- Precision comes from keywords, checksums and the clean corpus alone, so it will sit below a validating scanner's on the same rules.

## A redactor holds no global state, and the caller owns late secrets

**Status:** accepted
**Principles:** CP-7.

### Decision

A `Redactor` is an immutable value built from what the caller passes. It reads no environment. A program that learns a secret after start-up builds a new redactor with `with_values` and swaps it in.

Orbit keeps its values in process-wide statics with a two-hour expiry and a 256-entry cap (`env.rs:10–24`). Those are Orbit's policy for a long-running host, and scribe and canon have no use for them. They stay in Orbit, around the crate.

### Consequences

- A test builds its own redactor and needs no fixture to reset shared state; Orbit's `fixture_env` path has no counterpart.
- Orbit's registry rebuilds the automaton when a secret is added. That is rare against the number of lines redacted.

## The caller supplies the marker

**Status:** accepted
**Principles:** CP-7.

### Decision

A marker is a function from a finding's label and length to text. The crate ships `[REDACTED:<label>]` as the default, which ignores length. Building a redactor fails when a sampled rendered marker matches a rule — alone, inside a context form a context rule fires in, or rendered again at its own length — but no finite build-time scan proves an arbitrary callback clean at every length, label and neighbourhood. An isolated marker scan in particular proves nothing: a marker that matches nothing alone can still be captured by a header, assignment, JSON-property, query or URL-password rule once the surrounding text is present, and a callback that varies with length need not render the same marker twice.

Redaction is therefore idempotent only under the two conditions in [design, section 3.7](2_design.md#37-markers): nothing is found in redacted text, marker and neighbours included, and each marker is a fixed point when rendered again at its own length. A callback outside the conditions can re-mask its own output on the second pass, return under a different label, or churn between lengths without settling; meeting the conditions for every label and length the caller will render is the caller's obligation, with the builder's sampled check as the crate's guard against the common violations.

The three projects' formats are in their stored data already and are each a contract there. A single kit format would force two migrations of persisted records for no gain in safety.

### Consequences

- Orbit's rules that recognise its own markers inside a pattern (`\[REDACTED[A-Z_]*\]`) go away: findings are computed on the original text, so no rule ever sees a marker.
- A caller whose callback varies with length must keep it a fixed point at its own output length: a marker that prints the length it was given is refused at build, and would churn if it were accepted. A caller that adds value names later through `with_values` gets the same sampled check for the new labels.

## Match the original value and one percent-decoded reading
<!-- Exact matching and one layer of percent decoding. Wording changes require operator approval. -->

**Status:** accepted on 2026-12-29.
**Principles:** CP-1, CP-3.

### Decision

Keep exact matches and interpret each complete `%HH` escape once in a second reading. Both readings use the same index. Compare the decoded bytes with registered values and report spans in the original input. The same rule applies across stream chunks ([design, section 3.1](2_design.md#31-live-values)).

### Consequences

A spelling that preserves a literal escape while encoding other bytes can have a different meaning after decoding. Register both forms when both are sensitive. For example, registering `a%2Fb c` and `a/b c` covers `a%2Fb%20c` as well as the original. This also masks the plain text `a/b c`. The matcher neither recursively decodes input nor treats a plus sign as a space.

## Count rejected candidates in the traversal cost
<!-- Traversal cost includes rejected candidates. Wording changes require operator approval. -->

**Status:** accepted on 2026-12-29.
**Principles:** CP-4, CP-5.

### Decision

Widen the bound for live-value traversal from input bytes plus actual matches to input bytes plus all automaton outputs. A value may begin inside an escape. The index reports possible suffixes, then the matcher checks the preceding digits in bounded time. This approach avoids a separate table of possible interpretations and a new limit on registrations ([design, section 7](2_design.md#7-security-review)).

### Consequences

Nested suffixes can produce many candidates at one position, even on raw input with no matches. Count transitions and outputs separately for each reading. Only accepted findings enter the span merge. The existing [B7 measurement and exception](references/benchmark.md#stage-3-speed) remain unchanged.

## Task References

Stage 0 was measured under ORB-39124 and reconciled under ORB-39384; the record is [references/benchmark.md](references/benchmark.md).
