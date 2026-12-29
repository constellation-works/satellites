---
title: cw-redact — Overview
owner: claude
created_date: 2026-12-19
updated_date: 2026-12-29
status: Accepted
feature: cw-redact
doc_role: overview
stage: building
next: Keep the stage 1 and 2 rules. Retire the §R14 identifier waiver on the STD-05 v5 sync. The ordinary-word waiver remains open.
summary: A kit crate that masks secrets in text before it is stored or shown - the one redactor Orbit, scribe and canon each wrote separately - built on Orbit's engine, with detection measured against the leading open secret scanners on a public labelled corpus.
---

# cw-redact — Overview

The operator approved the [design](2_design.md) and [decisions](4_decisions.md) on 2026-12-28. The [stage 0 benchmark](references/benchmark.md) measures the starting point. The core and stream have landed. Stage 3 ended on 2026-12-29 because [neither trial](references/benchmark.md#stage-3-rule-trials) met both quality targets. The existing rules stay in place. The [live-value decision](4_decisions.md#a-live-value-is-masked-wherever-it-appears) tracks STD-05 §R14 separately.

Facts about the three existing redactors were read on 2026-12-19 from each repository's `agent-main`: orbit at `bfd9364f64`, scribe at `7b528fd1e0`, canon at `5b9291cb19`.

## 1. Motivation

[STD-05](../../standards/STD-05-security-boundaries/STD-05.md) §R13 requires every writer of persisted free text to pass it through one redactor, and §R14 says what that redactor may mask. Three projects each wrote that redactor:

| Project | Where | Lines |
| --- | --- | --- |
| Orbit | `crates/orbit-common/src/security/redaction/` | 2,506 |
| scribe | `crates/scribe-store/src/redact.rs` | 460, about 200 of them the redactor and the rest scribe's field inventory |
| canon | `crates/canon-core/src/redact.rs` | 263 |

They disagree, so each project leaks a different set of secrets and damages a different set of ordinary text:

| Behaviour | Orbit | scribe | canon |
| --- | --- | --- | --- |
| Which live values | variables whose name looks secret, values registered later, an explicit list | the values of configured names | thirteen fixed variables |
| Shortest value masked | 4 bytes; under 12 decimal digits is spared | 8 characters | 8 characters |
| Ordinary words spared | 11 (`user`, `true`, `main`, …) | none | 14 (`password`, `token`, `example`, …) |
| Where a value matches | anywhere | anywhere | only as a whole token |
| Encoded forms of a value | JSON-string and Rust `Debug` | none | none |
| Shape rules | 39 regular expressions | 6 prefixes, `AKIA`, bearer header, PEM | 15 prefixes, bearer |
| `ghp_` token, shortest tail | 36 | 8 | 30 |
| `sk-` token, shortest tail | 20 | 8 | 32 |
| PEM private key block | no | yes | no |
| AWS `ASIA`, Google `AIza`, GitLab `glpat-`, `npm_` | `AIza`, `glpat-`, `npm_` | none | `ASIA`, `AIza`, `glpat-` |
| Password in a URL, credential-named JSON keys | yes | no | no |
| A value split across two chunks of a stream | caught for live values only | not handled | not handled |
| What a mask looks like | `[REDACTED_AUTH]`, `[REDACTED_ENV]`, … | `[redacted:github-token]` | `***` |

Two things follow.

- **A fix has no way back.** Orbit's rules carry incident fixes that scribe and canon never received: the JSON-string body that stops at an escape, the `sk-` token boundary, the value that survives inside its own JSON encoding. Scribe has the PEM rule Orbit lacks.
- **The measurements differ.** Orbit leads the three on provider-token recall and scribe on overall precision. None meets both [strict thresholds](2_design.md#53-the-bars).

## 2. Core Concepts

- **Redactor.** An immutable value built once from the live values and a rule set. It reads no environment and holds no global state.
- **Live value.** A secret the program actually holds: a credential variable's value, a token it minted, a value it passes to a child. Matched by exact text, in every encoded form the crate knows. This is where a redactor can reach complete recall, and a scanner cannot.
- **Shape.** A credential recognised by its form alone: a provider prefix, a header, a key block. A shape is a rule; a rule is data.
- **Finding.** One detected span over the original text: where, which rule or value, never the secret itself. Every detector produces findings; overlapping findings merge; the text is rendered once.
- **Profile.** The `strict` profile selects shape rules for prose. The decision on a broader `wide` profile waits until after stage 3.
- **Marker.** What a finding is rendered as. The caller chooses; the crate ships one default.
- **Corpus gate.** The measurement that says how good detection is: a public labelled corpus, the three projects' own cases, and a clean corpus where nothing may be masked.

## 3. Goals and non-goals

Goals:

- One redactor, written once, so a fix reaches every project as a version.
- Complete recall for live values, in every encoded form, across chunk boundaries.
- Shape detection within a stated margin of the best open secret scanner, measured on the same corpus by the same harness, and re-measured when the rules change.
- No damage to ordinary text: on a corpus with no secrets the `strict` profile masks nothing.
- Fast enough to sit on every log line: one pass over the text, whatever the number of values and rules.

Non-goals:

- **A secret scanner.** No repository walking, Git history, archives or reports. Kingfisher and Betterleaks do that; this crate masks text a program is about to write.
- **Live validation.** The crate never contacts a provider. A redactor that sends candidate secrets over the network is a leak.
- **Personal data.** Names, emails and addresses are a different problem with different rules.
- **Which fields are free text.** Each project keeps its own inventory (§R13); the crate masks the strings it is handed.
- **A project's own error type, paths or token formats.** Orbit's `OrbitError` walk, its home-directory rewrite and its `orbl_` token stay in Orbit; the last is a rule Orbit adds.

## 4. At a Glance

| Concern | Where |
| --- | --- |
| What moves from each project and what stays | [design, section 2](2_design.md#2-the-line) |
| The pipeline: values, shapes, filters, spans | [design, section 3](2_design.md#3-the-pipeline) |
| The crate's surface and dependencies | [design, section 4](2_design.md#4-the-crate) |
| What "near state of the art" means, and how it is measured | [design, section 5](2_design.md#5-the-quality-bar) |
| The stages | [design, section 6](2_design.md#6-the-stages) |
| What the crate cannot do | [design, section 8](2_design.md#8-limits) |
| The approved choices and their consequences | [decisions](4_decisions.md) |

## 5. Who takes it

scribe and canon already depend on the kit. Each needs a separate decision before replacing its redactor. Stage 3 authorizes neither switch. Orbit follows the path `cw-sandbox` set: it switches after Orbit 1.0.0, and its own redaction tests are the proof that the switch changed nothing it did not mean to. formation, limbus and the template take it when they first persist free text; none has a redactor today.

## 6. Risks

- **A wrong mask reaches every project at once.** A rule that masks an ordinary word damages scribe's records and Orbit's logs in the same release. The clean corpus is the gate for that, and a project moves only when it bumps its pin.
- **A missed secret is silent.** Nobody sees the token that was not masked. The corpus gate is the only evidence, and it measures a public corpus, not this operator's actual secrets.
- **The benchmark corpus is imperfect.** CredData's credentials are obfuscated rather than real — by example values, whole example files, or generated strings ([design section 5.1](2_design.md#51-corpora)) — so that section scores C1 with checksum filters off, and the Betterleaks author, who benchmarked on it, puts its label noise at about ±0.05 in F1.
- **Provider formats change.** The [decision to keep the existing rules](4_decisions.md#stage-3-keeps-the-existing-rules) leaves gaps in provider coverage. The measured recall floor still applies.

## Task References

Stage 0 was measured under ORB-39124 and reconciled under ORB-39384; the record is [references/benchmark.md](references/benchmark.md).
