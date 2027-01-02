---
title: cw-redact — Design
owner: claude
created_date: 2026-12-19
updated_date: 2027-01-01
status: Accepted
feature: cw-redact
doc_role: design
summary: What moves into cw-redact from Orbit, scribe and canon and what stays, the detection pipeline (live values in every encoded form, shape rules as data, filters, merged spans), the crate's surface and dependencies, the measured quality bar against open secret scanners, and the stages.
---

# cw-redact — Design

The operator approved this design on 2026-12-28. The reasons are in the [overview](1_overview.md) and the choices in the [decisions](4_decisions.md). Facts about the three existing redactors were read on 2026-12-19: orbit at `bfd9364f64`, scribe at `7b528fd1e0`, canon at `5b9291cb19`. Facts about other tools come from their own pages, listed in [section 9](#9-sources). Section 5 distinguishes their published figures from the stage 0 measurements.

## 1. The method

`cw-sandbox` is a port: algorithms move unchanged and Orbit's goldens prove it. This crate cannot follow that rule whole, for two reasons. The three copies disagree, so there is no single behaviour to preserve. And the operator's bar is detection near the state of the art, which none of the copies reaches.

So the method is: **keep Orbit's engine where it encodes an incident, replace what limits quality or speed, and measure every step.**

- What is kept is named in [section 2](#2-the-line), with the file it comes from.
- What is replaced is named in [section 3](#3-the-pipeline), each with the observed need.
- Every existing test case of the three projects becomes a row in a shared table ([section 5](#5-the-quality-bar), corpus C2). A row either passes or is a difference that is listed and decided. Nothing changes silently.

## 2. The line

| From | Moves into the crate | Stays in the project |
| --- | --- | --- |
| Orbit `redaction/env.rs` | encoded forms of a value (JSON-string, `Debug`); the eligibility rule; the secret-name heuristic; the chunk holdback; invalid UTF-8 passed through | the process-wide statics; the two-hour expiry and 256-entry cap of issued secrets; Orbit's own session-id variable names |
| Orbit `redaction/pattern.rs` | the context rules (headers, JSON properties, assignments, query `key=`, URL passwords); the provider rules; the SSH identifier rules as an opt-in group; the whole-token check | the `orbl_` lease token, as a rule Orbit adds |
| Orbit `redaction/values.rs` | explicit-value masking with merged spans, and the cases where masking a value exposes a credential boundary | nothing |
| Orbit `redaction/error.rs` | the JSON walk, with and without credential-named keys | the `OrbitError` walk; the home-directory rewrite; `credential_safe_location` |
| scribe `redact.rs` | the PEM private-key rule, failing closed on a missing end marker; the labelled marker | `REDACTED_FIELDS` and the per-record field walkers; the segment-heading trim |
| canon `redact.rs` | the `ASIA` rule; its ordinary-word list; the mask that never lengthens a field, as a marker | `SECRET_VARS` |

The home-directory rewrite is privacy, not a secret, and only Orbit has it. It composes after redaction and stays where it is.

## 3. The pipeline

Every detector reads the original text and produces findings. Findings merge. The text is rendered once.

```
text ──┬─► live values (literal forms and percent spellings  ) ──┐
       ├─► shape rules (keyword gate, if any ► regex ► filter) ──┼─► merge spans ─► render markers
       └─► shape rules again over value-masked text ─────────────┘
```

### 3.1 Live values

A live value is matched by exact text. The crate matches each value in these forms:

| Form | Why | Source |
| --- | --- | --- |
| raw | the value itself | all three copies |
| JSON-string body | an audit blob serialized before redaction holds `\n` and `\"`, not the raw bytes | Orbit |
| Rust `Debug` body | a tracing `?field` holds the `Debug` escapes | Orbit |
| base64, standard and URL-safe alphabets, at all three byte alignments | `Authorization: Basic`, Kubernetes secrets and config dumps carry a secret inside a larger base64 string, where it starts at any of three offsets | new; modelled on how CI log maskers register a secret, not independently verified |
| percent-encoded | a token with `+`, `/` or `=` in a URL query | new |

Raw, quoted and base64 forms share a contiguous Aho-Corasick NFA with the keyword prefilter. `Matcher::find` steps the NFA on each original byte with `MatchKind::Standard` and prefiltering off. It enumerates all pattern IDs at each match state. It also runs the percent matcher when the input contains a percent sign. Both paths preserve original source offsets.

**Percent spellings.** The raw form always matches. A second reading replaces each complete `%HH` token with one byte. It accepts either hex case and escaped unreserved bytes. It leaves other bytes alone, including plus signs. It does not decode recursively or combine percent decoding with base64. Each valid UTF-8 region of byte input is independent.

For example, the value `a%2Fb` matches the raw spelling and `%61%252Fb`. The mixed spelling `%61%2Fb` decodes to `a/b`, so it does not represent that value. A percent sign followed by two hex digits in a value must itself be escaped when other bytes are escaped.

Escapes cannot overlap because neither digit can start another escape. The scanner keeps a second state of the same NFA over this single decoded reading. It starts from the raw state just before the escape and steps at most once per token. It stops when no future value can include the last escape. Only raw-value roles apply to decoded outputs. Source offsets come from a bounded queue of token starts. A value can begin at either digit of an escape. For each possible one- or two-digit start, index the nonempty remaining suffix and check the preceding escape's digits exactly on a hit. Occurrences with no escape inside the span are already raw matches.

**Traversal cost.** A constant number of traversals takes time linear in input bytes plus automaton outputs, including candidates rejected in constant time. Merging depends on the accepted findings. On `aaaa`, the raw form `aa` reports three occurrences and adding `aaa` raises that to five. All five merge into `0..4`. See section 7 for the distinction between candidates and findings.

Enumeration must not use a non-overlapping iterator (`find_iter` under `LeftmostFirst` or `LeftmostLongest`): it suppresses a later-starting match that overlaps its predecessor, so the merge in [section 3.4](#34-spans) never receives the part that extends the union. With patterns `ABCDEF` and `DEFGHI` in `ABCDEFGHI`, leftmost-longest reports only `0..6`; `Matcher::find`'s every-match traversal reports `0..6` and `3..9`, whose union `0..9` is the merged span, leaving no part of either value in the rendered text (the test in [section 3.4](#34-spans)). The same holds through a chain: findings that overlap only through intermediaries still merge into one run. In `aho-corasick` 1.1.5, `Standard` is the only match kind that supports overlapping searches; it is also the only kind its stream iterator accepts, though that iterator yields non-overlapping matches and must not be used directly ([section 3.6](#36-streams)).

The builder groups equal original values under the bytewise smallest name before compiling percent spellings. Each live form is indexed by its spelling and carries an `Edges` condition: the boundary-symbol conditions that a shared base64 symbol on either side must meet, and whether the URL alphabet applies. Registrations with the same spelling and the same condition are aliases with identical match conditions, and the bytewise smallest name wins among them. Grouping by spelling is not the same as choosing a name. One index key can hold several live roles with different conditions, each with its own winner, alongside every keyword role for that spelling, and `scan` checks each role's condition at each hit. Where different paths produce the same source span, the ordering in [section 3.4](#34-spans) selects the same winner for either registration order.

**Eligibility** filters candidate values found by name, where nobody vouched for the value. It lowers the risk of masking known ordinary words and short numeric ids (the ordinary-word clause of STD-05@3 §R14), and it inspects only the candidate value globally — never the surrounding identifier at a match site (see [the live-value decision](4_decisions.md#a-live-value-is-masked-wherever-it-appears)):

- at least `min_chars` **Unicode scalar values** (`chars().count()`) after trimming (`value.trim()`), **not** UTF-8 bytes (`value.len()`). The default is 8, matching scribe's and canon's length unit (`chars().count()`). Orbit (`redaction/env.rs:485–490` at `bfd9364f64`) checks UTF-8 bytes (`trimmed.len() >= 4`), so passing `min_chars = 4` does **not** reproduce Orbit's byte floor: a trimmed multibyte value of 1–3 characters with 4 or more UTF-8 bytes (such as `éé`, `abé`, `🔑` or `日本語`) is accepted by Orbit and rejected by `min_chars = 4`;
- not an ordinary word, matched case-insensitively (`eq_ignore_ascii_case`) after trimming: the disjoint union of Orbit's 11 words (`user`, `true`, `false`, `none`, `null`, `root`, `main`, `test`, `prod`, `local`, `auto`, `env.rs:492–498`) and canon's 14 words (`authentication`, `authorization`, `credential`, `credentials`, `definitely`, `development`, `example`, `password`, `passwords`, `placeholder`, `production`, `secret`, `secrets`, `token`, `redact.rs:22–37`) — 25 words total;
- not a run of fewer than 12 ASCII decimal digits, which recurs inside ids and timestamps (Orbit). For pure ASCII digits, byte length and character count coincide, so `< 12` bytes and `< 12` characters are equivalent.

Trimming applies only to the eligibility check; matching uses the original value and its encoded forms, as Orbit does. A value the caller hands over explicitly is matched as long as it is not empty, as Orbit's `redact_secret_values_text` does.

Intended migration behaviour for each adopter's named values:

| Adopter | Floor in `cw-redact` | Intentional changes from the cited revision |
| --- | --- | --- |
| Orbit (`bfd9364f64`, stage 5) | `min_chars = 4` (deliberate change, not byte-for-byte parity) | Switches from UTF-8 bytes (`trimmed.len() >= 4`) to characters, rejecting trimmed 1–3-character values of ≥ 4 UTF-8 bytes unless registered explicitly (or Orbit decides before stage 5 to add a byte-length compatibility check). Adopts the 25-word union, sparing canon's 14 words (5–14 ASCII letters, all eligible at floor 4). Trimming and `< 12`-digit exclusion match Orbit. |
| scribe (`7b528fd1e0`, stage 1) | `min_chars = 8` (default) | Length unit stays characters (`MIN_SECRET_CHARS`). Gains trimming (whitespace-padded values trimming below 8 characters are rejected), the 25-word union (10 of canon's words are 8+ characters and were previously masked; Orbit's 11 and canon's 4 shorter words stay under 8 characters), and `< 12`-digit exclusion (8–11 ASCII digits were previously masked). |
| canon (`5b9291cb19`, stage 1) | `min_chars = 8` (default) | Length unit stays characters (`MIN_VALUE_CHARS`). Gains trimming (values trimming below 8 characters or to one of the 10 long ordinary words are rejected) and `< 12`-digit exclusion (8–11 ASCII digits were previously masked). Canon's 14 words already match case-insensitively because all 14 are ASCII letters; Orbit's 11 words are 4–5 characters and stay under 8 characters. Named values match anywhere instead of only as whole tokens, as required by the [live-value decision](4_decisions.md#a-live-value-is-masked-wherever-it-appears). |

Values match anywhere, not only as whole tokens. Canon's whole-token rule spares a value glued to word characters, as in `abc<value>def` and `prefix<value>`, but still masks a delimited value, as in `https://host/?t=<value>&x=1`, where `=` and `&` are not word characters, and a value directly preceded by a combining mark (U+0301), an identifier-continue character outside that alphanumeric-or-`_` predicate (see [the live-value decision](4_decisions.md#a-live-value-is-masked-wherever-it-appears) for the boundary condition). A secret concatenated into a log line without delimiters is the glued case. Eligibility reduces ordinary-word collisions globally, while matching anywhere deliberately trades away canon's whole-token boundary so concatenated secrets do not leak. That trade-off does **not** by itself satisfy STD-05@3 §R14's ordinary-identifier clause. The [live-value decision](4_decisions.md#a-live-value-is-masked-wherever-it-appears) records the two local deviations, their limits and the upstream amendment.

**Which variables are secret** stays the caller's choice: scribe passes its configured names, canon its list. For a caller that wants the heuristic, `secret_name` is Orbit's `is_sensitive_env_name`, with the exceptions passed in instead of naming Orbit's variables.

### 3.2 Shape rules

A rule is data:

| Field | Meaning |
| --- | --- |
| `id`, `label` | a stable id (`github-token`) and the label a marker shows |
| `pattern` | a Rust `regex` |
| `secret` | the capture group that is masked; the rest of the match is kept as written |
| `keywords` | literals. A rule with keywords needs one of them in the text before its pattern runs. An empty list leaves the rule active on every text; `Rule::new` builds rules with an empty list |
| `filter` | none, a checksum, or rarity — an upper token-efficiency cutoff ([section 3.3](#33-filters)) |
| `profile` | `strict` or `wide` |
| `group` | `credential`, or `ssh-identifier`, which a caller opts into |
| `examples`, `counter_examples` | strings a test checks: each example must be found, each counter-example must not |

The keywords of every keyword-gated rule share the automaton for literal forms. A gated rule's pattern runs only when one of its keywords was seen. A keyword-free rule adds no literal and is not gated: its pattern runs on every text, whether or not any keyword was seen. `Rule::new` builds keyword-free rules, so a rule a project adds that way stays active. The need is cost again: Orbit applies all 39 patterns to every string, one full pass each (`pattern.rs:448–457`). With a prefilter, a line with no keyword costs one automaton pass and no regex, but only in a configuration where every rule is gated. A keyword-free rule runs its regex on that line, so the no-regex cost holds only when every rule is gated.

Enumerating a shape rule is not a single search. The pipeline needs every match a rule makes, with its `secret` capture group, as findings for [section 3.4](#34-spans) to merge, so a rule runs a full match iteration over the text (and again over value-masked text in the second pass of [section 3.4](#34-spans)), not one `find` or `captures`. In the locked `regex` 1.13.2 that distinction matters: a single search (`find`, `captures`) is `O(m * n)` — linear in the haystack length `n` for a fixed pattern size `m` — but the general bound for iterating over all matches (`find_iter`, `captures_iter`) is `O(m * n^2)`, because each match search can rescan the remaining haystack (for example, a greedy alternation branch that scans to the end before a later branch's early match is reported, repeated at each position). A compile-size limit bounds `m` only; by itself it does not make a full iteration linear. A tighter bound for shape-rule enumeration holds only under a stated qualification: a search API that restores it (the `regex-automata` meta iterators in earliest mode, which give up greedy match semantics — not assumed here), rule constraints that exclude the rescanning worst case, or an input limit bounding `n`. The keyword prefilter does none of these: it decides whether a pattern runs at all, and once it runs, iteration cost is the pattern's over the whole text.

The strict profile keeps two sources of rules.

1. **Context rules, ported from Orbit.** Header lines, JSON properties, `key=value` assignments, query `key=`, passwords in URLs. These carry the incident fixes and are kept as written.
2. **Provider rules the copies already have.** Orbit's, scribe's PEM block, canon's `ASIA`. Where two copies disagree on a minimum length, the provider's documented format decides, and the row is recorded.

Stage 3 tested Betterleaks provider rules as a third source. The [two trials](references/benchmark.md#stage-3-rule-trials) failed to meet B3 and B4 together. The [decision](4_decisions.md#stage-3-keeps-the-existing-rules) closes the search without importing any rules.

### 3.3 Filters

A filter runs on the captured secret after the pattern matches, and can only remove a finding.

- **Checksum.** Some token formats end in a checksum of the rest, so a string of the right shape that fails it is not a token. Kingfisher ships these as "offline checksums". Stage 3 added no checksum filters.
- **Rarity.** A generic rule (`secret = "…"`) matches any quoted string, so it needs a test for "looks random". The current best published test is token efficiency: the length of a string divided by the number of byte-pair tokens it encodes to, with the `cl100k_base` vocabulary in the article's experiments. The direction is an **upper cutoff, not a floor**: English packs many characters into a token, so ordinary text has a high ratio; a rare, secret-like string encodes to many short tokens, so a *low* ratio is the credential-like signal. A candidate passes only when its ratio is on the low side of the cutoff — at or below (`<= 2.5`) in the extracted-values experiment below, and strictly below (`< threshold`, rejecting `>= threshold`) in the published end-to-end code.

Three configurations in the February 2026 article ["Rare Not Random"](https://lookingatcomputer.substack.com/p/rare-not-random) must not be conflated. Stage 0 ([section 5.2](#52-reference-tools), [section 6](#6-the-stages), [references/benchmark.md](references/benchmark.md)) measures the third and only a ratio-only count split for the first; it does not reproduce configuration 1's full classification experiment, and the second is published context only.

1. **Extracted-values experiment (classification only).** The author's ground-truth database was built from CredData's index files, omitting rows marked `X` and rows categorised `UUID` and deduplicating by location (normalised file path and line start). Each retained value was extracted from its data file on its indexed line at the `ValueStart`/`ValueEnd` range, falling back to the whole stripped line when those coordinates are missing. The chart script classified that extracted population — not every indexed value — after stripping surrounding quotes, dropping empty values and values whose cleaned length is under six characters, and deduplicating by cleaned value, ground-truth flag and category. He states explicitly that this does not evaluate detection from raw text — it evaluates token efficiency as a post-regex filter on already-captured candidates, not as a standalone detector. At an upper token-efficiency cutoff of 2.5 (pass when `<= 2.5`) he reports recall 98.6% and precision 57.3% (F1 0.725); for Shannon entropy at the generic-secret cutoff of 3.5 (pass when `>= 3.5`, the opposite direction) he reports recall 70.4% and precision 21.1% (F1 0.325). Adding his word filter — rejecting a value with more than one occurrence of a word of 4 or more characters — gives token efficiency recall 95.8% / precision 80.4% (F1 0.874) and entropy recall 67.1% / precision 76.6% (F1 0.715). These are the author's own figures from a script he says was machine-written; he could not get CredData's benchmarking script working and wrote his own. Stage 0 does **not** reproduce this experiment. The harness (`scripts/redact-bench/score.py`, `token_efficiency`, called from `scripts/redact-bench/bench.py`) runs only a raw `cl100k_base` ratio split at `2.5` on CredData's located values (Unicode code points divided by ordinary BPE tokens) and emits raw counts in three buckets: `At or above 2.5` (including exact equality, `2 * len(value) >= 5 * tokens`, so equality is grouped with the high, non-credential-like bucket rather than the published chart classifier's positive `<= 2.5` class), `Below 2.5` (strictly below), and `No value` (unlocated single-line annotations). Because exact equality is merged into `At or above 2.5`, the checked-in table cannot recover the published positive (`<= 2.5`) count exactly. The remaining reproduction work — still unrun — is separating exact equality into the `<= 2.5` positive class (or its own bucket), applying the published preprocessing, comparing Shannon entropy at `3.5` (`>= 3.5`), applying the word filter (>1 occurrence of a word of 4 or more characters), and reporting precision, recall and F1 metrics.
2. **Tuned end-to-end result (the published F1 0.892).** Running the Betterleaks scanner over the CredData dataset with the author's own configuration — new rules added and tweaks made to the existing default config, the token-efficiency filter, and a low entropy cutoff on the generic rule (`generic-api-key` carries `entropy = 2.73` alongside `tokenEfficiency = true` in his `token_efficiency.toml`) — yields precision 0.9128, recall 0.8725, F1 0.8922. The article labels that run "Token Efficiency + (Low) Entropy on Generic Rule + Rule tweaks". Its variants show the parts: just token efficiency plus the rule tweaks gives F1 0.8696 (dropping the low generic entropy cutoff adds roughly 700 false positives: 1722 against 1031), and just entropy plus the rule tweaks gives F1 0.7756. The published end-to-end token-efficiency filter is also adapted from the chart comparison above: it strips newlines from the analysed candidate when its byte length is under 20 and it contains a newline or carriage return, it rejects unconditionally when the analysed candidate contains a dictionary word of 5 or more characters as a substring (case-insensitive), and separately — only to select the cutoff on short inputs — its upper cutoff **varies for short inputs**: 2.5 generally, lowered to 2.1 when the analysed byte length is under 12 and a separate check finds a dictionary word of 3 or more characters (that second check never rejects on its own, and without such a match the cutoff stays 2.5; matching candidates pass only below the cutoff). Duplicates were removed before this benchmark, and the author cautions that some CredData labels look wrong, so the F1 could be off by roughly ±0.05.
3. **Measured default-rules reference run (stage 0).** This design's stage 0 runs Betterleaks with its **default rules** through the same harness as the other reference tools on C1 and C3 ([section 5.2](#52-reference-tools)), and separately records only the ratio-only token-efficiency count split at 2.5 described under configuration 1 (not a reproduction of configuration 1's published preprocessing, entropy or word-filter comparisons, or classification metrics). It does not run the author's tuned configuration of configuration 2, so its Betterleaks numbers are a new measurement on this design's harness — not a reproduction of F1 0.8922, and not expected to match it. The bars in [section 5.3](#53-the-bars) are fixed from the measured reference tools, not from the published tuned figure.

Rarity needs a byte-pair vocabulary of over a megabyte. It sits behind a `wide` feature, off by default.

### 3.4 Spans

Findings are spans over the original text. Every enumerated occurrence is a finding ([section 3.1](#31-live-values)): enumeration is not thinned to a non-overlapping subset first. Overlapping spans merge into one: a merged span is a run of findings whose spans overlap, directly or through a chain, and its span is the union of the run — a later-starting finding that extends an earlier one extends the merged span to its own end. Merge work runs over every reported finding — including overlapping findings that collapse into the same merged span — so its cost grows with the report count, not only with the number of final merged spans. The text is rendered once, from the merged spans, so no part of a merged span survives in the output.

Two steps adjust assignment matches before the merge:

- **A shared quote.** A quoted value can end in another assignment, as in `api_key="x_api_key=" text`. The quote that closes it then also matches as an opening quote. That second match is dropped only when its text starts with a space, directly or after separators, or holds only separators. The other quotes of that style on the line must also pair up, and the first assignment must start after the one before it has ended. A stream segment that starts or ends inside a line always keeps the match. So does a line that an invalid UTF-8 byte interrupts in `bytes`, where only LF ends a line; the other lines of the input behave as in a one-shot scan.
- **A covered end.** When another shape match covers the character that ends a value, the value's span grows to the next character that can end it. The marker would otherwise hide that end, and a second pass would take the text after the marker as the value. A live value does not extend a match this way.

A merged span takes the label of its winning finding. The winner is chosen from one kind: a live value if the run has one, otherwise a shape. Within that kind it is the first finding by:

1. the earliest start;
2. the longer span;
3. the smaller name (for a live value) or `id` (for a shape), compared as bytes.

The builder refuses two rules with the same `id`, so rule 3 always decides between two shapes that tie on the first two. Those two shapes necessarily match the same original span — same start and same length, hence the same original bytes — and rule 3 selects the smaller rule `id`, compared as bytes. The same ordering resolves equal live spans from different matching paths by name. Two findings from one rule that tie there carry the same label, so the tie changes nothing.

Rule order and value order take no part in this choice. Two things stay invariant, and they differ:

- **Spans** do not depend on rule order, value order or labels. A merged span is the union of its run, and that union is the same whichever finding names it. Adding or removing a rule can change spans, because it changes the findings.
- **Rendered markers** do not depend on rule order or value order, because the choice reads only kind, position, length and name or `id`. They do depend on which rules exist: a rule added later that wins a merged span changes that span's label, and so its marker. A rule's `label` is part of the marker contract ([section 3.7](#37-markers)).

This replaces Orbit's sequence of replace-all passes and the segment bookkeeping `pattern.rs` and `values.rs` keep to recover original offsets after each pass. Two properties come with it:

- **Idempotent, under the marker conditions of [section 3.7](#37-markers).** Repeat redaction preserves output only when two things hold for every marker the redactor can render: no rule or live value finds anything in the redacted text, and rendering a marker again at its own length with the same label gives the same marker.

An earlier version of this section claimed redacting redacted text always changes nothing, because a marker matches no rule, checked by rendering the marker for every label and scanning the result at build time. That scan cannot prove the claim. A marker that matches nothing on its own can still be captured by a context rule once the surrounding text is present (`Authorization: <marker>`, `token=<marker>`, a JSON property, a URL password), can complete a match together with neighbouring text, or can itself be, contain or complete a live value. And because the marker is a function of the span's length ([section 3.7](#37-markers)), a second pass renders it at the marker's length, not the secret's; a callback whose output varies with length need not produce the same marker twice. A scan of one isolated rendering per label therefore says nothing about other lengths, labels added later by `with_values`, or neighbouring text, and no finite scan can prove an arbitrary callback clean at every length. The builder's check in section 3.7 is a sampled guard against the common violations, not a proof, and the remaining obligation is the caller's.
- **Order-free.** Rules and values can be added in any order. The invariants above say what that guarantees.

One case needs a second pass. A live value can sit inside a longer credential that no pattern matches until the value is hidden: Orbit's `sk-` rule over literal-masked text (`pattern.rs:341–350`). So when a value was found, the shape rules also run over the text with each value span replaced by a placeholder, and those findings join the merge under the same key. Orbit's tests for exposed boundaries are the cases this must pass.

**Tests.** Through the public API (`Redactor::builder`, `text`, `scan`), each run with both orders of the rules:

- Two shape rules, `alpha` (label `ALPHA`) and `beta` (label `BETA`), whose matches overlap in three ways: the same start with different lengths, where the longer match's label wins; the same start and length, where `alpha` wins; and different starts, where the earlier start wins even when the later match is longer. Each asserts equal `text()` and `scan()` output in both orders, and the expected label.
- A live value named `deploy-token` and a shape rule `github-token`, with distinct labels, overlapping on one secret. The value's label must be the same in all four combinations of rule order and value order.
- Two live values under different names (`alpha-token` and `beta-token`) holding the same value, built through the public API in both orders. Both orders assert identical `scan()` findings — same span, same winning name, the bytewise smallest (`alpha-token`) — and identical `text()` markers. The same assertion covers a collision between encoded forms, where one name's raw value is the base64 form of the other name's value, so the compiled bytes still coincide under two names. Intended location: `crates/cw-redact/tests/span.rs`, when the crate lands at stage 1; no crate exists yet.
- Two partially overlapping distinct live values, registered explicitly with `.value("alpha-token", "ABCDEF")` and `.value("beta-token", "DEFGHI")` so eligibility ([section 3.1](#31-live-values)) does not filter the synthetic strings out, over the input `ABCDEFGHI`, built through the public API in both value orders. Each order asserts the same single merged `scan()` finding — span `0..9`, naming `alpha-token`, the winner by earliest start (rule 1 above) — and a `text()` result that is exactly the one marker for that merged finding, with no character of the union surviving: in particular not the `GHI` that a non-overlapping enumeration would leave unmasked. Intended location: `crates/cw-redact/tests/span.rs`, when the crate lands at stage 1; no crate exists yet.
- Dense overlapping live values that collapse into one span: registered explicitly with `.value("short", "aa")` and `.value("long", "aaa")` over `aaaa`, built through the public API in both value orders (and compared against registering only `"short"`). Each order asserts the single merged `scan()` finding — span `0..4`, naming `"long"` (earliest start `0`, longer length `3` beats `"short"`'s `2` by rule 2 above) — and a single rendered marker for `0..4`, confirming the complete-union result is unchanged even though adding `"long"` increases overlapping reports from 3 (`0..2`, `1..3`, `2..4`) to 5 (adding `0..3`, `1..4`). Intended location: `crates/cw-redact/tests/span.rs`, when the crate lands at stage 1; no crate exists yet.
- A build with two rules that share an `id` fails.
- Repeat redaction in context. For each shipped context form — a header line, a `key=value` assignment, a JSON property in text, a query `key=`, and a password in a URL — a secret sitting in that form is redacted, and the result is redacted again and must be unchanged. This runs with the default marker and with each shipped format (Orbit's upper-case set, scribe's `[redacted:<label>]`, canon's `***`), and with the marker left glued to word characters on either side, as the surrounding text of a finding leaves it. A marker that passes a scan on its own but is captured by one of these forms around it fails this test.
- A marker that is clean alone but fires in context is refused at build. The test callback renders a plain word in place of every marker: alone, no shipped rule matches it, but inside the header and assignment templates of [section 3.7](#37-markers) a context rule captures it as the value. Building with that callback fails, where a builder that scanned each marker only in isolation would accept it.
- Length-dependent rendering. A callback that prints the length it was given (for example `[len=<n>]`) is refused at build: rendering it at a sampled length and again at that rendering's length gives a different marker, so it is no fixed point and would churn on every pass. A callback whose output does not depend on length, and one whose output renders itself unchanged at its own length, pass the length check, and secrets of lengths below, inside and above the sampled spread and the marker's own length all satisfy `text(text(x)) == text(x)` under them.
- Labels added later are checked too. `with_values` adding a named value whose label's sampled marker matches a rule, alone or inside a context template, fails instead of silently producing a redactor whose output a second pass would change.
- A property test (C4) generates rule sets and values, shuffles their order, and asserts equal spans and markers. It also asserts `text(text(x)) == text(x)` for generated inputs, including inputs that already contain markers inside the context forms above. The property runs with the shipped markers only: no finite generated test proves an arbitrary caller callback, whose lengths and neighbourhoods are unbounded, so the repeat-redaction property for those callbacks rests on the caller's obligation in section 3.7.

### 3.5 Structured text and bytes

- **JSON.** A walk that redacts string values and keeps keys, numbers and structure, so a provider result stays usable. An option masks the whole value under a credential-named key (`authorization`, `x-api-key`, the `api_key` family, `aws_secret_access_key`), as Orbit's `redact_all_json_with_keys` does. This is how a password with no shape is caught: by the key it sits under.
- **Bytes.** Valid UTF-8 spans are redacted and invalid bytes are copied through, as Orbit does. Live values are matched on bytes, so a value next to invalid bytes is still found.

### 3.6 Streams

A captured stream arrives in chunks, and a secret can straddle two. Two different equalities must not be conflated. **Live-value parity is unconditional** (short of refusal): for every stream that reaches `finish` without a `PendingLimit` error, `Stream` preserves the same overlapping live-value union as one-shot `text()` and `scan()` ([section 3.1](#31-live-values), [section 3.4](#34-spans)) of the accepted bytes, across every chunk boundary, across `flush()`, and across newline and 8 KiB line-cap boundaries — those boundaries never split a live union. A chunk that `push` refuses is not accepted, so it is outside that equality.

**Shape parity is conditional.** The line stage in `crates/cw-redact/src/stream/line.rs` checks credential shapes within each finalized segment. A newline, the 8 KiB line cap, `flush()` or EOF can end a segment. A possible PEM block has its own buffer. The result depends on which boundaries a rule needs.

- A shape split across segments can go undetected because neither segment contains the whole shape.
- A complete provider token keeps the identifier check on each side, even across a segment boundary. Plain `é` on either side of a complete `sk-` token suppresses it. If `é` is a finalized live match, both one-shot and streamed matching can mask the token and its neighbor separately. A token longer than the line is the exception, described under the holdback buffers below.
- A context rule can match at the start of a new segment even when the entire credential is in that segment. For example, flushing after the `x` in `xBearer demo` gives `Bearer` a word boundary, so the stream masks `demo` while one-shot matching leaves the text alone. Flushing after `see ` in `see x-api-key: demo tail` puts the header at the start of a segment. The header rule masks `demo tail` where the one-shot assignment rule masks only `demo`.

In both examples, splitting the input across two calls to `push` without a flush preserves the one-shot result. The context changes when the stream finalizes the prefix, even though the input contains no newline.

**Why `aho-corasick` 1.1.5's stream iterator cannot be used.** Sharing `MatchKind::Standard` does **not** make the stream iterator equivalent to one-shot overlapping enumeration. In `aho-corasick` 1.1.5:

- `Automaton::try_stream_find_iter` (and `AhoCorasick::try_stream_find_iter`, `stream_find_iter`, `try_stream_replace_all` and `try_stream_replace_all_with`) explicitly yields **non-overlapping** matches (`src/automaton.rs:552–567`): `StreamChunkIter::get_match` reads only match index `0` (`src/automaton.rs:1241–1243`), and `StreamChunkIter::next` resets `self.sid = self.start` after every match (`src/automaton.rs:1142`).
- With `ABCDEF` and `DEFGHI` on `ABCDEFGHI`, one-shot `Matcher::find` traversal reports `0..6` and `3..9` (union `0..9`), while `try_stream_find_iter` reports only `0..6`. It resets to the start state at offset 6, the end of the consumed `ABCDEF` match, after the `DEF` suffix at offsets 3..6 has already been consumed. `DEFGHI`, which starts at offset 3, is never matched, so `3..9` is dropped. With same-start prefix patterns such as `app` and `append` (the example in `src/ahocorasick.rs:1656–1673`, patterns `["append", "appendage", "app"]` on `"append the app to the appendage"`), `try_stream_find_iter` emits `app` at offset 3 — where it is the only match — and resets `self.sid = self.start` before `append` finishes, so the longer `append` match is dropped by the post-match reset rather than by reading only match index `0`. For true same-end nested patterns such as `DEF` and `ABCDEF` on `ABCDEF`, match index `0` is the longer match (`0..6`), so reading only index `0` drops the shorter suffix match (`3..6`).
- It is also `std::io::Read`-driven (pull-based) rather than push-based (`push`, `flush`, `finish`), and `AhoCorasick` itself does not implement `automaton::Automaton` publicly in 1.1.5 (the concrete `dfa::DFA`, `nfa::contiguous::NFA` and `nfa::noncontiguous::NFA` types do).

**Overlap-preserving live-value matching.** `Stream` drives the same concrete contiguous NFA directly — the shipped `Matcher::advance` / `Matcher::live_at` over the `MatchKind::Standard` automaton that `Matcher::find` steps one-shot — without `try_stream_find_iter` and without prefilter skipping. Starting from `sid = aut.start_state(Anchored::No)` and absolute offset `cursor = 0` (with emitted offset `emitted = 0`):

1. **Step every byte without resetting.** For each incoming byte `b`, advance `sid = aut.next_state(Anchored::No, sid, b)` and set `end = cursor + 1` (`cursor = end`). Never reset `sid` to `start` on a match: the failure chain keeps every proper suffix of the stream active for future matches.
2. **Enumerate every match at every end offset.** When `aut.is_match(sid)` is true, loop `index` over `0..aut.match_len(sid)`. For each `pid = aut.match_pattern(sid, index)` that carries a live-value role (pure keyword-only entries do not emit live-value findings; equal-byte canonicalization from [section 3.1](#31-live-values) has already assigned each distinct spelling and match condition its bytewise smallest name), emit candidate finding `(span = (end - aut.pattern_len(pid))..end, name)`. Empty patterns cannot exist because explicit values are non-empty and eligibility enforces `min_chars >= 1`, so every match has length `>= 1`.
3. **Coalesce overlapping pending runs incrementally.** Keep a sorted, pairwise-disjoint queue of pending merged live-value runs, each holding its union `span` (`start..end`) and its current winning finding under [section 3.4](#34-spans) (earliest `start`, then longer span, then bytewise smallest `name`). When a new finding `f` with span `s..e` arrives, coalesce it with **all** pending runs that strictly overlap it (`r.start < e && s < r.end`), replacing them with one run whose span is `min(starts)..max(ends)` and whose winner is the best of `f` and the coalesced runs' winners. Adjacent touching spans (`r.end == s`) do **not** merge. A single new finding can bridge previously disjoint pending runs, and a chain of overlapping values can grow longer than the longest single pattern without being split. The chain is not cut at `max_live_value_len` or at the 8 KiB line cap. The pending-byte cap below is what refuses a further chunk instead.
4. **Compute a conservative release position.** After a successful `push`, `cursor` counts all accepted bytes. Both readings stop at `end = cursor - waiting`, before any undecided escape. `safe` is a lower bound on where a match involving unprocessed or future bytes can start. It may precede the actual start of every possible match.
   - With no live values compiled, `safe = cursor`.
   - For the raw reading, look up the longest proper prefix of any live form that could end with the last processed byte. Include shared base64 symbols and pending trailing-symbol checks. Subtract this width from `end`, saturating at the start of the retained buffer. An empty processed buffer has width zero. So does the raw reading before a pending escape if no registered value contains a literal percent sign.
   - For the decoded reading, use the last decoded byte to look up a prefix width in tokens. Map that many retained tokens back to the first token’s original byte offset, or use `end` for zero width. Keep the last escape if its final digit can end a prefix that starts inside it. Take the earlier of the raw and decoded positions and round up to the next UTF-8 character boundary if necessary. No live form can start inside a scalar.
   - **Finalization invariant:** no future byte can produce a match that overlaps, extends, re-labels or bridges any pending run whose `run.end <= safe`. Therefore, after each `push`:
     1. While the front pending run satisfies `run.end <= safe`, pop it, pass plain bytes `[emitted, run.start)` and the finalized merged live-value finding (`run.span`, `run.winner`) to the line/PEM stage, and set `emitted = run.end`.
     2. Compute `plain_end = match pending.front() { Some(front) => safe.min(front.start), None => safe }`. Pass plain bytes `[emitted, plain_end)` to the line/PEM stage and set `emitted = plain_end`.
     3. Retain bytes `[plain_end, cursor)`, `sid`, and all remaining pending runs (each has `run.end > safe`).

**Percent holdback.** With live values registered, a trailing `%` waits for more input. A trailing `%` and one hex digit wait when a value contains a literal percent sign or the digit can be the high nibble of a registered byte. Both scans defer those one or two bytes so findings arrive in end-offset order. At EOF process any unfinished escape literally. Keep at most one source offset per byte of the longest value between pushes. A short push appends to that history and can roll back by truncation. Only a push longer than the window can evict old offsets before commit, so the cost of saving the window in that case is bounded by incoming bytes.

**Stage 2 implementation.** `Matcher::safe` and `PercentState::safe` use prefix lengths indexed by the final byte. Neither checks that the preceding bytes actually match that prefix. For example, with `abjc` registered, `jjj` ends in the last byte of `abj`, so the stream can retain all three bytes. The decoded reading of `%6A%6A%6A` can likewise retain nine source bytes. Keyword-only patterns contribute nothing to the holdback. The stream keeps offsets relative to the retained buffer and rebases them after each commit.

**Continuing pending runs.** A pending run stays open while its `end` is strictly after `safe`. Its `start` does not advance. When that run is the front of the queue and `front.start <= safe`, the plain-end step sets `plain_end` to `front.start`, so the retain step keeps every original byte of `[front.start, cursor)` for as long as the run continues. That span is the open union `[front.start, run.end)` plus the unmatched suffix `[run.end, cursor)`. A chain that keeps overlapping — including one value that overlaps itself, repeated for the rest of the stream — leaves `plain_end` at the run's start, and the retained span grows with `cursor`. The same span is what is retained when several pending runs are open: `plain_end` follows the front run, and the bytes between disjoint open runs stay inside `[plain_end, cursor)` because a later finding can still bridge them.

`max_live_value_len` counts the longest complete live form in original bytes, including shared base64 symbols and up to three bytes per percent-encoded byte. It bounds the holdback for a potential new match, not the length of an open overlap chain. The 8 KiB line cap applies only after bytes reach the line stage. A newline inside the open run does not release it.

Those bytes stay retained because the masking contract is not yet decidable. The marker depends on the winning label and the union's length ([section 3.7](#37-markers)), and a later byte can still extend, bridge or re-label the run. Emitting any byte of the open union as plain text, or emitting a marker before `run.end <= safe` or `finish`, splits one union or leaks part of it — the failure `flush` is forbidden to cause. The unmatched suffix is retained because a match that starts at or after `safe` can still overlap the open run. Bytes before `plain_end` have already been released and are not part of this buffer.

**Pending-byte cap.** `Redactor::builder().max_pending_bytes(n)` sets the cap on that retained span. The default, when the caller does not set one, is 65_536 (64 KiB). The cap counts original bytes in `[plain_end, cursor)` after a chunk has been stepped, coalesced and finalized. It is not the chunk's length, not a per-run budget, not `max_live_value_len`, and not the 8 KiB line buffer or the PEM hold. `n` may be any `usize`, including a value smaller than one registered form. The stream observes whatever value was configured.

`push` commits the chunk only when that post-finalization length is `<= max_pending_bytes`. It then returns `Ok` with the text rendered from bytes this commit finalized, which is empty while the open run still withholds everything from the output. A run that continues for the rest of the input, past `max_live_value_len` and past 8 KiB, still returns `Ok("")` from `push` and from `flush` on every commit that stays within the cap, and it still withholds every byte of `[plain_end, cursor)`. When the run later finalizes, or on `finish`, the concatenation carries the same live-value union as one-shot `text` of the accepted bytes: one marker for the whole union, the winner from [section 3.4](#34-spans), and no byte of the union left in the clear. Full output parity also depends on the shape and context conditions at the start of this section.

When the post-finalization length would exceed the cap, `push` returns `Err(Error::PendingLimit { limit })` and commits nothing. `limit` is the configured `max_pending_bytes` — not an internal constant, and not the length that would have been retained. `cursor`, `sid`, the pending runs, the retained bytes and the output already returned are unchanged, and the chunk is not consumed. The call does not emit a partial marker, does not emit retained bytes as plain, does not drop or split the open run, and does not reset `sid`. `Display` and `Debug` of the error include `limit` and no retained byte, secret, value, name or span. The error's `kind()` is `cw_base::Kind::Refused`. A later `push` is judged the same way, so the caller can retry a shorter slice. Once the retained length equals the cap and the front run is still open, a further byte that keeps the run open is refused. Another byte of a self-overlapping chain always does, because the run's end moves with `cursor` and the post-finalization length is one past the cap. A chunk that finalizes the run is accepted when the retained length after that finalization fits, even if the chunk is longer than the cap and even if the open run was past the cap in the middle of the chunk. `finish` masks an accepted prefix without requiring that committing chunk. The cap is not a high-water mark inside the chunk.

`flush` and `finish` do not return `PendingLimit`. `flush` still releases only finalized line bytes up to `plain_end` and still withholds the open run. `finish` sets `safe = cursor` and finalizes the runs already retained under the cap. For every stream that reaches `finish` with no `PendingLimit`, concatenating every `Ok` output carries the same live-value union as `text` of the accepted bytes; that live-value parity is the unconditional masking guarantee on success. For shape matches, splitting a credential or creating fresh context can change the result. One-shot `text`, `bytes`, `json` and `scan` do not apply the cap: the caller already holds the input. Refusing a chunk does not mean `text` of the same bytes would fail.

For bytewise input, a run of length `L` followed by `k` unmatched bytes can still occupy `L + k` bytes while `safe` remains before its end. The next byte can move `safe` past the run or keep it open, depending on both readings. Size the cap for the retained original bytes, including undecided escapes, even if no value matches ([section 8](#8-limits)). `redactor.max_live_value_len()` returns the longest live-value form in bytes, excluding keyword-only patterns, or 0 when none is compiled. It returns a length, never a value.

The default of 64 KiB admits a live-value span longer than the 8 KiB line cap as one marker when the peak fits, and it stops an open run from occupying a log sink for the life of the stream. A caller who needs a longer chain raises the cap on the builder. A caller who wants the refusal sooner sets a smaller one. `PendingLimit.limit` is that configured number.

**Holdback buffers and shape rules.** `Stream` holds back:

- the live-value holdback `[plain_end, cursor)` and open pending live-value runs above;
- the current segment of finalized bytes, normally up to 8 KiB, including the wait for a token’s right boundary. A live union stays intact even when it takes the segment beyond the cap.
- the original text kept in front of a token whose cut moved back, with that segment's live spans, until the segment that begins with the token is rendered or split. It is context for re-matching only, is never rendered again and is not counted against `max_pending_bytes`.
- everything from a private-key header until its end marker, with no size limit; neither the 8 KiB line cap nor `max_pending_bytes` applies to it.

Because bytes after `plain_end` are withheld from the line/PEM stage, a newline or the 8 KiB line cap inside an open run does not release or split that run. It stays one union until `run.end <= safe` or `finish`, unless `push` has already refused the chunk that would have extended it past the pending-byte cap. When a line completes (newline, 8 KiB cap, `flush`, or `finish`), shape rules run over the line — and, when it contains any finalized live-value span, also over the line with each finalized live-value span replaced by a placeholder (the second pass of [section 3.4](#34-spans)) — then merge with the finalized live-value spans under section 3.4's comparator and render markers once. A finalized live-value span that exceeds the 8 KiB line cap is emitted as one merged finding/marker rather than split at the cap, when the pending-byte cap admitted the bytes the run retained. The converse asymmetry is deliberate: a credential *shape* that straddles a newline, the 8 KiB cap, a `flush()`, or the start/end of a buffered PEM block is checked only within one finalized segment and can therefore be missed, where one-shot `text()` over the whole input — which has no line segments — would find it. A following live span acts as a delimiter in the token check. A preceding live span can expose the token through the placeholder pass and the anchored check just after the span. The stream carries one bit across a segment boundary to record whether the preceding scalar is an identifier character outside a live span. It checks token candidates before merging so an overlapping live or context finding survives if a token is suppressed.

If a token ends at a proposed cut with no right neighbor yet, the line stage waits. Within the line budget an identifier continuation can extend the shape, including a dash that might also start a PEM header. Repeated flushes while waiting leave the segment intact. At the cap the next finalized scalar supplies the right context. It can continue a token as an identifier character, or as a character that the token’s own rule accepts, such as the dot in a `ghs_` token. In both cases, when the token starts after the segment's first byte, the line stage moves the cut back to the token's start when space permits. A scalar that is neither ends the token at the cut, and the segment is rendered there with the token masked if its rule matched it. A cut before a possible PEM header also retains any crossing token. Both cuts account for the entire connected group of overlapping token and live spans. When a cut moves back, the line stage keeps the original, unrendered text before it, with that segment's live spans, and matches the next segment with that text in front. Matches that end before the cut are dropped, so the kept text only decides context and is never rendered again. A context rule that covers the token therefore still covers it after the move. The kept text is released when the segment that begins with the token is rendered or split. A group that fills the buffer cannot move back indefinitely, and a live union always stays intact. A live neighbor or EOF acts as a delimiter. A longer shape split by the cap can still be missed. A provider token that its rule continues past the line limit, because the scalar at the limit is one the rule accepts, has its first line masked. This holds even where one-shot matching would leave the token alone because an identifier character follows its end. The rest of the token can still be missed. Length alone does not establish this: the rule must match the prefix as a token. A token that ends exactly at the limit is masked unless the next scalar is an identifier character its rule rejects, in which case it is not masked, as in one-shot matching. Waiting uses the existing line buffer, plus the segment kept before a moved token, and leaves the pending-live budget unchanged.

**`flush` and `finish`.**

- `flush` asks the line stage to render finalized bytes already passed to it, subject to the PEM and token waits. It does not advance either matcher, resolve an unfinished escape, recompute `safe` or close a pending live run. Unmatched text can therefore remain pending across repeated flushes. A later `push` can advance `safe` and pass those bytes to the line stage for rendering at a boundary or the next flush. `finish` resolves the remaining input. A flush can change shape matches by splitting a shape or creating a new starting position for a context rule. These effects leave the live-value union intact.
- `finish` marks EOF (`safe = cursor`), finalizes every remaining pending run in order, hands all remaining bytes up to `cursor` and their finalized live-value spans to the line/PEM stage, runs shape rules (and the value-masked second pass where applicable), merges, and renders the remaining output.

**Tests (stage 2).** Through the public API (`Redactor::builder`, `text`, `max_live_value_len`, `stream` with `push`/`flush`/`finish`). See `crates/cw-redact/tests/stream.rs` and the shared generated cases in `tests/live.rs`. Every live-value case registers synthetic short strings explicitly with `.value(...)` so eligibility ([section 3.1](#31-live-values)) does not filter them out. The two parities are exercised separately. **Live-value parity** (concatenated `Ok` output equals one-shot `text()` for the live union, with no `PendingLimit`): `overlapping_values_remain_one_run_across_flush`, `interactive_prefix_and_line_boundaries`, `live_union_crosses_the_line_cap_and_newline` and `long_runs_are_not_split_at_the_line_limit` in `crates/cw-redact/tests/stream.rs`, together with the one-shot overlap contract in `aliases_and_transitive_overlaps_are_order_independent` and `dense_overlap_is_one_union_but_adjacent_matches_stay_separate` in `crates/cw-redact/tests/live.rs`. **Shape boundaries.** `flush_can_hide_a_straddling_shape` covers a split token. `token_edges_preserve_identifier_context_across_flush_and_line_cap` checks both edges, punctuation and EOF. `a_flush_waits_for_the_end_of_a_complete_token` checks continuations. `waiting_for_a_token_edge_respects_caps_and_partial_headers` covers a full line and a split PEM header. `provider_tokens_and_pending_headers_stay_together` and `moving_the_segment_edge_keeps_overlapping_live_runs_intact` check both outcomes of a possible header. `a_token_can_continue_in_the_next_segment_within_the_line_budget` checks the cap. `live_overlap_survives_suppression_of_an_edge_token` checks that the overlapping live bytes stay masked. `live_neighbors_allow_token_matches_on_either_side` checks plain and registered `é` beside a synthetic token, including a segment break at the cap for each live case. In the same file, `flush_can_create_a_word_boundary_or_line_start_for_context_rules` checks both context examples against one-shot matching and every unflushed split. The pending-byte cases also assert the refusal.

- **Partially overlapping values.** `.value("alpha-token", "ABCDEF")` and `.value("beta-token", "DEFGHI")` over `"ABCDEFGHI"` and `"prefix ABCDEFGHI suffix"`, in both value registration orders, streamed at every single-split boundary, as 1-byte chunks, and with `flush()` at each boundary (including immediately after `"ABCDEF"`). Every run asserts the exact same output as one-shot `text()` — one marker for `alpha-token` covering the full union (`0..9` / `7..16`), not two markers, and with no character of the union (in particular not `GHI`) surviving.
- **Chain spanning multiple chunks.** `.value("alpha", "ABCDEF")`, `.value("beta", "DEFGHI")`, `.value("gamma", "GHIJKL")` and `.value("delta", "JKLMNO")` (union length 15. For these six-byte values the full widths are 6 bytes raw, 8 bytes for an aligned base64 form, 9 for a shifted one and 18 for a percent-encoded form. `max_live_value_len` returns 18 for these registrations, since a six-byte value's percent form is 18 bytes; `longest_live_form_includes_shared_base64_symbols` in `crates/cw-redact/tests/live.rs` asserts that for `ABCDEF`. The 15-byte union is longer than every raw and base64 form and shorter than the 18-byte percent form that sets the public maximum) over `"xABCDEFGHIJKLMNOy"`, in forward and reverse registration order, delivered in 3-byte chunks (`"xAB"`, `"CDE"`, `"FGH"`, `"IJK"`, `"LMN"`, `"Oy"`), 1-byte chunks, and splits with `flush()` between chunks (including after `"xABCDEF"` and `"xABCDEFGHI"`). Every run asserts `"x" + marker("alpha") + "y"`, identical to one-shot `text()`, with a single merged union covering `1..16` and no substring of the chain surviving. The chain is 15 bytes and every run calls `finish`, so this case does not establish the retention contract for a run that stays open. The continuing-run case below does.
- **Earlier-starting match completing after `flush`.** `.value("inner", "CDEF")` and `.value("outer", "BCDEFG")` over `"ABCDEFG"`, split as `push("ABCDEF")`, `flush()`, `push("G")`, `finish()`. Asserts `"A" + marker("outer")` — neither `"B"` leaked nor `inner` winning.
- **Bridging match across disjoint pending runs and `flush`.** `.value("left", "AB")`, `.value("right", "EF")` and `.value("bridge", "ABCDEFGH")` over `"ABCDEFGH"`, split as `push("ABCDEF")`, `flush()`, `push("GH")`, `finish()`. Asserts the single marker for `bridge` (`0..8`).
- **Same-end nested matches.** `.value("short", "DEF")` and `.value("long", "ABCDEF")` over `"ABCDEF"`, chunked and flushed across boundaries. Asserts the single marker for `long` (`0..6`), matching one-shot. This case checks only that output. It does not detect index-0-only emission: `aho-corasick` 1.1.5 reports the longer same-end match first (index 0, `0..6`) in either registration order, and the shorter match lies inside it, so dropping it never changes the merged span, the winner or the rendered marker. The partially overlapping case above is the one that fails when the stream resets after a match.
- **Adjacent non-overlapping values.** `.value("first", "ABCDEF")` and `.value("second", "GHIJKL")` over `"ABCDEFGHIJKL"`, chunked and flushed. Asserts `marker("first") + marker("second")` (two markers, matching one-shot; touching spans do not merge).
- **Interactive `flush` and conservative holdback.** `flush_waits_for_a_conservative_suffix_even_without_a_match` registers `abjc`. A flush returns nothing for `jjj`, `%6A%6A%6A` or the unfinished `%6`. Pushing `!` lets the next flush return the whole input including the punctuation. Finishing instead returns the original bytes. `interactive_prefix_and_line_boundaries` also tests a trailing space with and without a matching prefix.
- **Equal-byte canonicalization and shape overlap.** Equal-byte live values across chunks and `flush` match one-shot's bytewise smallest name; a finalized live value overlapping a shape rule on the same line yields the single merged span with the live value's label.
- **Continuing pending run under the cap.** `.max_pending_bytes(20_000)` and `.value("pair", "aa")`. Push 9_000 bytes of `a` — longer than `max_live_value_len()` for this value and longer than 8 KiB — as 1-byte chunks on one stream and as a few large chunks on another. Call `flush()` after every chunk, and do not call `finish` yet. Every `push` and `flush` returns `Ok("")`: no `a` and no marker. The original bytes from the run's start at offset 0 through `cursor` are still retained. Then `finish()` equals `text` of those 9_000 bytes: one `pair` marker, and no `a` surviving.
- **Default cap observed on `push`.** With `.value("pair", "aa")` and no call to `max_pending_bytes`, one `push` of 65_536 `a`s returns `Ok("")`. A further `push` of one `a` returns `Err(PendingLimit { limit: 65_536 })`. `Display` and `Debug` of the error contain `65536`, `kind()` is `Refused`, and neither formatting contains `aa` or a run of `a`. The stream is unchanged: `finish()` equals `text` of the 65_536 `a`s. On a stream that has not finished, a second `push` of that same one-byte slice returns the same error.
- **Configured cap, judged after finalization.** `.value("pair", "aa")`. Let `L = max_live_value_len()`, which is at least 2 because the raw form is `aa`. With `.max_pending_bytes(32)`, thirty-two one-byte pushes of `a` each return `Ok("")`, and the next `a` returns `PendingLimit { limit: 32 }` — the configured 32, not 65_536 and not 8 KiB. `kind()` is `Refused`. `finish()` equals `text` of those 32 `a`s. Separately, `.max_pending_bytes(L)` and one `push` of `L + 1` bytes of `a` followed by `L` bytes of `q` returns `Ok`, and the output equals `text` of that slice. `q` occurs in no compiled form of `aa`. The slice is longer than the cap. After the chunk the `aa` run has ended, and `L` trailer bytes bring `safe` to that end under the conservative holdback (it needs `max_live_value_len - 1`), so the retained length is at most `L - 1`, which fits in the cap. A check that refused the slice because the open run reached `L + 1` bytes in the middle of the chunk would fail this case. The cap is the retained length after finalization.

### 3.7 Markers

The three projects persist three marker formats, and each is a contract in its own stored data. The caller supplies the marker as a function of the finding's label and length. For a merged span these are the label of its winning finding and the span's length, as [section 3.4](#34-spans) defines. The crate ships one default, `[REDACTED:<label>]`. Orbit's upper-case set, scribe's `[redacted:<label>]` and canon's length-capped `***` are each a few lines in their project.

Repeat redaction preserves output only under two conditions, for every label the redactor can render (its rules' labels and its named and explicit values' names) and every span length it can be asked to render:

1. **Nothing is found in redacted text.** Scanning text containing a rendered marker finds nothing: not the marker alone, not the marker inside a context form a context rule fires in (a header line, a `key=value` assignment, a JSON property, a query `key=`, a password in a URL), not the marker glued to neighbouring word characters, and not a match spanning the marker and its neighbours. Live values are findings too, so a marker that is, contains or helps complete a live value, in any of its encoded forms ([section 3.1](#31-live-values)), breaks this condition. For the JSON entry point the same equality must also hold for the whole-value mask under a credential-named key ([section 3.5](#35-structured-text-and-bytes)), which re-fires on already-redacted values by construction.
2. **The marker is a fixed point under re-rendering.** Where `m` is the marker rendered for a label at a span's length, rendering that label again at `m`'s length gives `m` again. A length-dependent callback that breaks this churns on every pass even when its label never changes: a marker that prints the length it was given renders a different length each time. The default marker ignores length, so this condition holds for it by construction, as it does for the three shipped formats; all four are also tested in context ([section 3.4](#34-spans) Tests) rather than assumed clean there.

The builder's check covers only a sample of these conditions, because neither the callback's lengths nor the neighbourhoods a marker can land in are bounded. For every label known at build, the builder renders the marker at a fixed spread of lengths (proposed: every length from 1 to 64, and each rendering's own length), scans each rendering alone and inside the context templates named in condition 1, and checks condition 2 for those pairs; a finding or a non-fixed rendering is a build error. `with_values` reruns the same check for the labels it adds. Passing establishes that the sampled cases are clean and nothing more: a callback can be clean at every sampled length and still match a rule at an unsampled length, in an unsampled neighbourhood, or under a label nobody has rendered yet. The remaining obligation is the caller's — a marker callback must satisfy both conditions for every label and length it will be used with. A callback outside them can re-mask its own output on the second pass, come back under a different label, or churn between lengths without settling, and the crate does not claim otherwise. In particular, scanning a rendered marker on its own is never offered as proof of idempotence for an arbitrary callback.

## 4. The crate

### 4.1 Surface

```rust
let redactor = Redactor::builder()
    .named_values(pairs, Eligibility::default())   // (name, value) found by name
    .value("deploy-token", minted)                 // vouched for by the caller
    .profile(Profile::Strict)
    .rule(orbit_lease_token())                     // a project's own rule
    .marker(Marker::default())
    .max_pending_bytes(65_536)                     // default; cap on retained [plain_end, cursor)
    .build()?;                                     // fails if a sampled marker matches a rule (3.7)

redactor.text(input)            // -> String; one-shot, not subject to the pending-byte cap
redactor.bytes(input)           // -> Vec<u8>
redactor.json(value, Keys::Named)   // feature `json`
redactor.scan(input)            // -> Vec<Finding>: span, rule id or value name, never the secret
redactor.is_credential(input)   // the whole text is one high-confidence token
redactor.max_live_value_len()   // -> usize; longest individual live form in bytes, including shared base64 symbols and percent escapes (three bytes per original byte), 0 if none; never a value
redactor.stream()               // -> Stream
stream.push(chunk)              // -> Result<String, Error>; PendingLimit refuses the chunk
stream.flush()                  // -> Result<String, Error>; does not return PendingLimit
stream.finish()                 // -> Result<String, Error>; does not return PendingLimit
redactor.with_values(more)      // a new redactor that shares the compiled rules
```

- A `Redactor` is immutable, `Send + Sync`, and cheap to clone. It reads no environment and no file, and makes no network call.
- A program that learns secrets as it runs (Orbit, when it mints a token or starts a child) keeps its own registry and swaps in `with_values`. The expiry and the cap are that program's policy.
- `Debug` on a `Redactor` prints value names and rule ids, never a value (§R13), as scribe's does.
- `scan` exists because `text` is built on it. A merged finding names its winning finding's rule id or value name ([section 3.4](#34-spans)), so `scan` and the rendered marker agree. Orbit's `is_high_confidence_single_token_credential` is `is_credential`.
- `max_pending_bytes` is the stream cap from [section 3.6](#36-streams). `push` is where a configured value is observed: the `limit` of `Error::PendingLimit` is that `usize`, and `kind()` is `Refused`. `flush` and `finish` return `Result` and do not produce `PendingLimit`; on this cap they return `Ok` with the released text. `with_values` keeps the cap along with the compiled rules. One-shot `text`, `bytes`, `json` and `scan` ignore the cap.

### 4.2 Modules

| Module | Holds |
| --- | --- |
| `value/` | forms, eligibility, the secret-name heuristic |
| `rule/` | the rule type, the built-in table, the profile and group |
| `filter/` | checksums; rarity under the `wide` feature |
| `scan/` | the automaton, the prefilter, span merging |
| `render/` | markers, text, bytes, JSON |
| `stream/` | the chunk holdback and the pending-byte cap |
| `error/` | the builder's refusals and `PendingLimit` |

### 4.3 Dependencies

| Dependency | For | Note |
| --- | --- | --- |
| `cw-base` | the error's `Kind` | |
| `regex` | the rule patterns | already a workspace dependency |
| `aho-corasick` | the value and keyword automaton | new as a direct dependency; already in `Cargo.lock` through `regex` |
| `serde_json` | the JSON walk and the JSON-string form | already a workspace dependency; the walk is behind the `json` feature |
| a byte-pair vocabulary | rarity | [deferred with the wide profile](4_decisions.md#the-wide-profile-waits-until-after-stage-3) |

`scripts/check-dependency-direction.sh` gains the row `cw-redact: cw-base`. The crate does not depend on `cw-app`: it takes values as pairs, and the caller reads its own `Env`. The crate implements base64 spelling and percent tokenization locally and uses the existing Aho-Corasick dependency.

The crate passes the kit's [entry rule](../cw-kit/2_design.md#1-what-may-enter-the-kit): it is mechanism, three projects wrote it, its dependency reason is the rule table and automaton that nothing else in the kit should inherit, and its subject is redaction.

### 4.4 What the crate does not do

No Vectorscan: both leading Rust scanners use it to scan gigabytes of repositories, and it brings a C++ build with CMake and Boost. A redactor handles lines and records, where an automaton prefilter and `regex` are enough; the [speed bar](#53-the-bars) checks that claim. No live validation, no decoding of archives or documents, no repository or history walking, no personal data.

## 5. The quality bar

"Near the state of the art" is a claim only a measurement can carry. This section says what is measured, against what, and what counts as passing.

### 5.1 Corpora

| Corpus | What | Where it lives |
| --- | --- | --- |
| C1, public | The [pinned CredData snapshot](references/benchmark.md) has 15,758 positive and 52,343 negative annotations (F and X) in 11,565 files. Each file retains its licence. | fetched by script, never vendored |
| C2, project cases | every case in the three projects' redaction tests, as rows of input and expected spans | checked into the crate |
| C3, clean | text with no secrets, where any mask is damage: the tracked sources and docs of the constellation repositories at pinned commits, less their redaction fixtures | fetched by script |
| C4, values | generated: random values, in every form, in varied surroundings; streamed, at every chunk split | a property test in the crate |

CredData obfuscates the credential values in its files by three documented methods, chosen so that real values are substituted while the detectability of the various tools is damaged as little as possible: replacing the real value with an example value where a fixed pattern is clear (CredData's example is an AWS access key); replacing the entire file containing credential information with an example file (its example is an X.509 key); and random key generation using a regex pattern derived from the character set of the real string and its length. Only the third method is random generation in the character set and length of the real string; the first two substitute example values or files, so the corpus is not one uniform random same-alphabet, same-length replacement. Directory and file names and the directory hierarchy are obfuscated separately.

Checksum policy, stated separately from the obfuscation methods above: because the substitution method varies by credential and need not preserve a value's original checksum, C1 is scored with checksum filters off, and checksum rules are proved by their own examples instead ([section 3.3](#33-filters)). That is this design's scoring policy for C1 — it does not follow from any single obfuscation method, and it is not a claim that every obfuscated value fails its checksum. SecretBench is larger (97,479 candidates, 15,084 true); its access terms have not been checked.

#### C2 named-value eligibility parity cases

In addition to the three projects' existing redaction tests, corpus C2 includes named-value rows that pin character-vs-byte length, trimming, digit exclusion and ordinary-word list differences at both `min_chars = 4` (Orbit's migration setting) and `min_chars = 8` (the default, for scribe and canon). Each row records whether the value is eligible (masked) in each copy at its cited revision and in `cw-redact`. Eligibility rows use a delimited (standalone) occurrence unless the case says otherwise; the four boundary rows below pin canon's exact adjacent-character predicate from [the live-value decision](4_decisions.md#a-live-value-is-masked-wherever-it-appears) — a word character (alphanumeric or `_`) touching on a side where the value's own touching character is also a word character — with an eligible value so that the boundary is the only variable:

| Case | Value (trimmed chars / bytes) | Orbit `bfd9364f64` | scribe `7b528fd1e0` | canon `5b9291cb19` | `cw-redact` (`min_chars = 4`) | `cw-redact` (`min_chars = 8`) | Intentional difference |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Below both floors | `"aé"` (2 / 3) | skip | skip | skip | skip | skip | none |
| 2-char, 4-byte | `"éé"` (2 / 4) | mask | skip | skip | skip | skip | Orbit: byte floor → char floor |
| 3-char, 4-byte | `"abé"` (3 / 4) | mask | skip | skip | skip | skip | Orbit: byte floor → char floor |
| 1-char, 4-byte | `"🔑"` (1 / 4) | mask | skip | skip | skip | skip | Orbit: byte floor → char floor |
| 3-char, 9-byte | `"日本語"` (3 / 9) | mask | skip | skip | skip | skip | Orbit: byte floor → char floor |
| At 4-char floor | `"éééé"` (4 / 8) | mask | skip | skip | mask | skip | none (at each adopter's floor) |
| Below 8-char floor | `"αβγδεζη"` (7 / 14) | mask | skip | skip | mask | skip | none (at each adopter's floor) |
| At 8-char floor | `"éééééééé"` (8 / 16) | mask | mask | mask | mask | mask | none |
| Padded under 8 chars | `"  abcdef  "` (6 / 6; 10 untrimmed) | mask | mask | mask | mask | skip | scribe, canon: trimming added |
| Padded short word | `"  user  "` (4 / 4; 8 untrimmed) | skip | mask | mask | skip | skip | scribe, canon: trimming + word list |
| 8 ASCII digits | `"12345678"` (8 / 8) | skip | mask | mask | skip | skip | scribe, canon: `< 12`-digit rule |
| 12 ASCII digits | `"123456789012"` (12 / 12) | mask | mask | mask | mask | mask | none |
| Orbit ordinary word | `"user"`, `"USER"`, `"true"`, `"auto"` (4 / 4) | skip | skip | skip | skip | skip | none |
| canon short word (5–7) | `"token"`, `"TOKEN"`, `"secret"`, `"secrets"`, `"example"` (5–7) | mask | skip | skip | skip | skip | Orbit: 25-word union |
| canon long word (8–14) | `"password"`, `"Password"`, `"production"`, `"authentication"`, … (10 words) | mask | mask | skip | skip | skip | Orbit, scribe: 25-word union |
| Padded ordinary word | `" password "` (8 / 8; 10 untrimmed) | mask | mask | mask | skip | skip | Orbit, scribe, canon: trimming + 25-word union |
| Delimited URL boundary | `"fixture-value"` (13 / 13) in `https://host/?t=<value>&x=1` | mask | mask | mask | mask | mask | none — canon masks: `=` and `&` delimit both sides |
| Glued identifier boundary | `"fixture-value"` (13 / 13) in `prefix<value>` and `my_<value>_id` | mask | mask | skip | mask | mask | canon: whole token → anywhere (underscore neighbour included) |
| Non-word value edge boundary | `"-fixturevalue"` (13 / 13) in `prefix<value>` (the text `prefix-fixturevalue`) | mask | mask | mask | mask | mask | none — canon masks: the touching value character `-` is not a word character, so the letter neighbour does not glue |
| Unicode identifier-continuation boundary | `"fixturevalue"` (12 / 12) as `a` + U+0301 + `<value>` | mask | mask | mask | mask | mask | none — canon masks despite the identifier continuing: U+0301 is identifier-continue but neither alphanumeric nor `_`, so it does not glue under canon's `word()` predicate; distinguishes the predicate from a general identifier boundary |
| Explicit contrast | `"éé"`, `"password"` via explicit `value` | mask | n/a (no explicit-value API) | mask (whole token) | mask | mask | canon: whole token → anywhere; otherwise none (bypasses eligibility) |

Every row marked as an intentional difference is decided before its adopter switches (stage 1 for scribe and canon; stage 5 for Orbit). In C2, `"password"`, `"Password"`, `"production"`, `"authentication"`, `"authorization"`, `"credential"`, `"credentials"`, `"definitely"`, `"development"`, `"passwords"` and `"placeholder"` are tested individually, alongside all 11 Orbit words and all 4 shorter canon words (`"example"`, `"secret"`, `"secrets"`, `"token"`).

### 5.2 Reference tools

The same harness runs these on C1 and scores them the same way: a labelled line counts as found when a finding overlaps the labelled value.

- the three existing copies, as the starting point;
- Betterleaks, default rules;
- Kingfisher, detection only, validation off.

Published figures, for orientation only. Each is the tool author's own and none shares a harness with another:

| Tool | Precision | Recall | F1 | Whose figure |
| --- | --- | --- | --- | --- |
| Betterleaks, tuned end-to-end ([section 3.3](#33-filters), configuration 2) | 0.913 | 0.873 | 0.892 | its author, February 2026 |
| CredSweeper | 0.917 | 0.808 | 0.859 | CredData's README, April 2022 |
| gitleaks | 0.526 | 0.244 | 0.334 | the same README |

The Betterleaks row above is the author's tuned end-to-end run, not the default-rules reference run listed at the head of this section: stage 0 measures the defaults itself on this harness ([section 3.3](#33-filters), configuration 3), and [section 5.3](#53-the-bars) is fixed from that measurement.

### 5.3 The bars
<!-- Quality bars, including B7 speed. Changes to the wording of section 5.3 require operator approval. -->

The [stage 0 report](references/benchmark.md) preserves the original proposals. The [approved bars](4_decisions.md#the-bars-are-set-from-a-measured-baseline) below add one constraint to every bar. **Never fall below the best of the three existing copies on that bar.** Use the same inputs and scoring, compare unrounded counts or ratios, and prefer lower damage and lower runtime. Record missing comparisons before claiming a pass. The only accepted exception is the [stage 3 B7 result](references/benchmark.md#stage-3-speed) for the measured implementation.

| Bar | Corpus | Passing |
| --- | --- | --- |
| B1, live values (one-shot) | C4 | every value masked in every form, in every surrounding tried; no exception |
| B2, no damage | C3 | `strict` masks nothing |
| B3, strict precision | C1, all categories | at least 0.98, above the best copy (scribe, 1,552/1,769) |
| B4, strict recall | C1, provider-token categories | at least the best measured recall minus 0.02 and at least Orbit’s 235/474 (about 0.4958) |
| B5, wide (deferred) | C1, all categories | F1 within 0.05 of the best measured tool (about 0.5709 required) and at least the best copy’s F1 |
| B6, project cases | C2 | every row passes or is a listed, decided difference |
| B7, speed | (a) a fixed representative log sample with 20 live values, in two variants: (a1) plus a growing number of registered forms that never match the sample, and (a2) plus a growing number of values whose forms match only at new disjoint positions; (b) a dense-overlap workload with multiple distinct overlapping values matching the same positions | On (a1), run at least as fast as Orbit’s current `redact_all`. As registrations grow, the observed report count and the raw transition count must stay fixed, because the raw loop advances once per input byte and so counts the fixed input length. The decoded count is separate: it is governed by the escapes in the sample and by the maximum registered raw length, since after an escape the decoded lane lasts up to that length in tokens ([section 3.1](#31-live-values)), so a longer registration can add decoded transitions without adding an accepted finding. Require the decoded count to stay fixed only when the fixture fixes that horizon — the sample has no escapes, or the maximum registered raw length is unchanged at every step — and otherwise record the maximum registered raw length at each step and account for any decoded-horizon growth explicitly. Account separately for all candidate outputs, including rejected ones. On (a2), run at least as fast as Orbit’s current `redact_all` at the same registrations after accounting for the added reports. Keep the raw transition count fixed, keep the decoded count fixed under the same fixture conditions as (a1) (otherwise account for horizon growth as there), and record candidate, report and merged-span counts at each step. On (b), report runtime alongside candidate counts and overlap density (reports versus merged spans) and preserve complete-union masking. |
| B8, live values at every split | C4, streamed | every value masked in every form at every chunk split; no exception |

B1, B8, B2 on a checked-in sample, B6 and each rule's examples run in `make ci`. B1 is runnable on the one-shot API at stage 1; B8 is the same values streamed, so it is runnable only at stage 2, once `Stream` exists. C1 and full C3 need the network and minutes of time; they run from `make redact-bench`, outside CI. Each run is recorded in `references/benchmark.md` with the commit and the tools' versions, and a change to the rule table re-runs it.

<!-- B7 transition and candidate counts. Changes to the verification wording require operator approval. -->
**B7 speed verification plan.** See the [measured results](references/benchmark.md#stage-3-speed). Use the same harness for every workload. Record input length, registered value and form counts, runtime and merged-span count in `references/benchmark.md`. Count transitions and candidate outputs separately for the raw and decoded readings. Count every output, including those rejected. Record accepted findings as reports before merging.

- *Representative log, fixed report count (a1):* run the fixed log sample with 20 live values against Orbit's current `redact_all` as the baseline, then add a growing number of registered forms that never match the sample. Record the observed reported-match count at each step and require it to stay unchanged — the count is checked, not assumed from the forms merely looking unrelated. A fixed accepted count fixes only reporting and merge work. Enumeration is bounded by input length plus all automaton outputs ([section 3.1](#31-live-values)), and an output can be a candidate that is rejected with no accepted finding: `transitions_and_conditional_reports_are_separate_costs` in `crates/cw-redact/src/scan/percent.rs` counts conditional outputs with zero accepted findings on raw input and on percent input. So record, at each step, raw transitions, decoded transitions, automaton outputs as candidates (raw and decoded, accepted or rejected) and accepted findings as separate counts, and account for any change in the candidate counts explicitly, as in a2. Flat runtime (automaton build excluded and recorded separately) supports single-pass text traversal only alongside those counts; growth in candidates is traversal work, not reporting cost, and is reported as such.
- *Representative log, disjoint additions (a2):* separately add values whose forms match only at positions disjoint from every existing match. Each new occurrence adds a report and its own merged span even though overlap does not increase ([section 3.1](#31-live-values): `"ABC"` on `ABCDEF` reports once, adding `"DEF"` reports `0..3` and `3..6`), so record the reported-match and merged-span counts at each step and account for their change explicitly rather than expecting a fixed total. On the fixed input, verify that the raw transition count stays fixed as registrations grow, because the raw loop advances once per input byte. Verify that the decoded transition count stays fixed only under the fixture conditions that fix its horizon: the sample has no escapes, or the maximum registered raw length (the longest registered raw value) is unchanged at every step, since after an escape the decoded lane lasts up to that length in tokens and a longer registration can add decoded transitions even when it adds no accepted finding. The recorded Stage 3 a1/a2 sample meets these conditions — its lines contain no `%` escape and its `demo` and `idle` registrations are equal-length — so this qualification does not change its measurements or the accepted B7 exception. If a step lengthens the maximum registered raw length, record that length and account for the added decoded transitions explicitly. Account for all candidate outputs in traversal and for the linear reporting and merge work of the added disjoint occurrences. Verify that runtime tracks these costs and stays at least as fast as Orbit’s current `redact_all` at the same registrations.
- *Dense overlap:* Run a crafted input where multiple distinct registered values match overlapping positions and collapse into one merged span, for example repeated characters with increasing pattern lengths. Check runtime against transitions and all candidate outputs, then the work of reporting and merging accepted findings. Verify that masking covers the complete union and selects the correct winner even when matches overlap. See `dense_overlap_is_one_union_but_adjacent_matches_stay_separate` and `aliases_and_transitive_overlaps_are_order_independent` in `crates/cw-redact/tests/live.rs`.

## 6. The stages

| Stage | Builds | Proved by |
| --- | --- | --- |
| 0, baseline | the harness; no crate code. Measures the three copies, Betterleaks (default rules) and Kingfisher on C1 and C3; records a ratio-only `cl100k_base` token-efficiency count split at 2.5 with equality in `At or above 2.5` ([section 3.3](#33-filters), configuration 1); full reproduction of configuration 1 remains unrun | `references/benchmark.md`; the bars in 5.3 become numbers |
| 1, core | values and forms, the copies' rules, spans, `text`, `bytes`, `json`, `scan`, markers | B1, B6. Each adopter decides separately when to switch. |
| 2, streams | `Stream` | B8 — B1 at every split |
| 3, rules | Search ended. Keep the core and stream unchanged. | No configuration met both B3 and B4. The operator accepted the [B7 exception](references/benchmark.md#stage-3-speed). No new full C3 run for B2. |
| 4, wide | deferred pending a separate decision after stages 1–3 | B5 if commissioned |
| 5, Orbit | Orbit switches, after Orbit 1.0.0 | Orbit's own redaction tests, with each difference listed in C2 |

Stages 1, 2 and 3 each have one task. Start the next only after the preceding stage meets its bars. Each stage needs independent security approval of its final commit and green required checks before landing. Changes to the approved design return to the operator.

## 7. Security review

Each stage's candidate gets a review against [STD-05](../../standards/STD-05-security-boundaries/STD-05.md) before a project switches to it, as `cw-sandbox` does. The questions for this crate:

- Can any path print, log or return a live value? `Debug`, errors, findings and panics are the places to look.
- Does a build-time refusal name the value that caused it?
- Can crafted input make redaction slow enough to stall a log sink? Two enumeration costs must not be conflated. For live values, [section 3.1](#31-live-values) bounds enumeration by input length **plus all automaton outputs**, including rejected candidates. A transition count alone misses this cost. With `1g`, `1gg` and successive longer forms registered, repeated `%67` tokens can produce all those suffix candidates at each end without a single accepted finding. Every candidate needs a bounded check. Track raw transitions, decoded transitions and candidate counts separately. Span merging processes accepted findings. For shape rules, the contract is different: [sections 3.2–3.4](#32-shape-rules) enumerate every match of each rule (with its `secret` capture group) over the whole text, and again over value-masked text, then merge the findings — a full match iteration, not a single search. In the locked `regex` 1.13.2 a single search (`find`, `captures`) is `O(m * n)`, linear in the haystack for a fixed pattern size `m`, but the general bound for `find_iter`/`captures_iter` is `O(m * n^2)` because each match search can rescan the remaining haystack; a compile-size limit bounds `m` only and does not by itself make iteration linear. The review therefore checks three things: that the rule table has no pattern whose size blows the compile limit; the regex match-iteration worst case on crafted inputs that pass the keyword prefilter and trigger rescanning (a greedy alternation branch scanning to the end before a later branch's early match, repeated per position), unless a tighter bound is qualified as in [section 3.2](#32-shape-rules) by the chosen search API (earliest mode restores `O(m * n)` only by giving up greedy match semantics, so adopting it is a match-semantics change, not a free fix), by rule constraints excluding that worst case, or by an input limit bounding `n`; and the dense-overlap behaviour measured under B7. Both paths must preserve the complete union and the winning label. An open overlap run cannot grow for the life of a stream: `push` refuses a chunk whose post-finalization retained span would exceed `max_pending_bytes` ([section 3.6](#36-streams)), and the error does not carry the retained bytes.
- Can crafted input make a marker that hides a later secret, or split a secret so that neither half matches?
- If a future design reopens imports, what would its converter trust beyond patterns and literals?

## 8. Limits

- **A password with no shape is invisible.** `chibearsfan123` reads as English. It is masked only as a live value, or under a credential-named key or assignment. The token-efficiency author names this as that method's failure case too.
- **Unknown formats.** Without a live value or matching context, an unknown shape can escape detection. A broader profile remains deferred.
- **Transformed values.** Hashed, encrypted, compressed, double-encoded, or split with other text between the halves.
- **A marker says a secret was there,** and of what kind. A caller that must hide even that uses a marker with no label.
- **Redaction is the last line, not the first.** STD-05 §R12 still keeps a secret out of argv and inherited environments.
- **The measured corpus is public code.** It says how the crate does on GitHub's leaked credentials, not on this operator's agents' transcripts. C2 and C3 are the local evidence.
- **A stream can reach the pending limit without a match.** The default `max_pending_bytes` is 65,536 original bytes. It covers both open overlap runs and text held for a possible prefix. The stream conservatively retains enough tokens for a proper prefix ending in the last decoded byte. Each token can occupy three source bytes. With a registered value longer than 21,845 bytes, that prefix plus an incomplete escape can exceed the default even when no value matches. For example, at a limit of eight bytes with `abjc` registered, `%6A%6A%6A` decodes to `jjj`. The last `j` could end the three-byte prefix `abj`, so the stream holds all nine source bytes and refuses the push. A following delimiter in the same chunk can resolve the prefix.
- **Refusal is atomic.** `push` returns `Error::PendingLimit` and leaves the stream unchanged. Retry with a different slice or finish the accepted prefix. Never forward refused bytes unchanged. The accepted prefix retains the one-shot live-value union at `finish`, subject to the shape boundaries in [section 3.6](#36-streams). One-shot `text` has no pending-byte cap.

## 9. Sources

Read on 2026-12-19. None was re-measured.

- Betterleaks: `github.com/betterleaks/betterleaks` (MIT). The gitleaks README names it as where its author's work continues.
- Token efficiency: Zachary Rice, "Rare Not Random", 20 February 2026, `lookingatcomputer.substack.com/p/rare-not-random`; reproduction code at `github.com/zricethezav/creddata_helpers`.
- Kingfisher: `github.com/mongodb/kingfisher` (Apache-2.0). Its README states 609 rules from Betterleaks, selected Veles detectors and its own; Vectorscan for candidates and Rust regexes for extraction; offline checksums; a `kingfisher-scanner` crate.
- Nosey Parker: `github.com/praetorian-inc/noseyparker`, archived on 24 April 2026 and replaced by Titus, which was not read.
- CredData: `github.com/Samsung/CredData`; credential-value obfuscation methods in its README's Obfuscation section.
- SecretBench: Basak, Neil, Reaves and Williams, MSR 2023, arXiv 2303.06729.

## Task References

Stage 0 was measured under ORB-39124 and reconciled under ORB-39384; the record is [references/benchmark.md](references/benchmark.md).
