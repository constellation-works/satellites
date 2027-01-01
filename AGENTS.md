# satellites — agent guide

Loaded as both `AGENTS.md` and `CLAUDE.md` (a symlink). satellites holds general-purpose Rust
crates, published for anyone to use.

## Rules

- Work only on authorized scope. Daniel owns releases: never run `cargo publish` (other than
  `--dry-run`), bump a published version, tag or trigger a release.
- A crate here must not depend on any Orbit (`orbit-*`) or other constellation-internal crate.
  Code that only makes sense inside Orbit stays in Orbit; Orbit adapts its own types onto
  these crates.
- Every crate is public API with semver: document every public item, ship a README and at
  least one example, and treat any change to a public type or behavior as a contract change.
- New crate: `crates/<name>/`, `[lints] workspace = true`, inherit `[workspace.package]`
  ([STD-02](docs/standards/STD-02-architecture-and-errors/STD-02.md) §R9, §R22), add a
  row to the README's Crates table in the same change.
- Update affected docs in the same change as the code. Edit this file only when a rule, a
  command or a pointer in it changes; describing a feature goes in that feature's docs.
- When scoping a task that changes a documented `cw-cli` command, rendering rule, or output
  contract (including design reconciliations), inspect both overview and feature sections of
  `crates/cw-cli/README.md` and `crates/cw-cli/src/lib.rs` before filing, checking each
  affected mode separately (for example JSON vs. human text and error paths). Add only the
  files whose claims need edits to `context_files` at creation; leave read-only references
  and unrelated internal changes unlocked, and keep feature details in the crate.
- Never commit secrets: not in code, docs, records, commit messages or filenames.

## Branching

- `agent-main` — dev integration via pull request. `main` — releases only.

## Gates

- Check the actual diff for security impact even when no label identifies it.
  Keep security changes in draft until an independent advisor approves the final
  commit and confirms fixes. Recheck the revision before landing. Apply this to
  pending, retried and automated deliveries too. Keep private evidence private.
- [Advisor review rules](docs/advisor-review.md) describe the GitHub controls,
  their prerequisites and how to verify enforcement. Treat missing evidence as a hold.
- `make ci-fast` and `make ci-lint` must pass before a task moves to review.
- Check selection (see [README.md](README.md#development)):
  <!-- ci-scope-summary:begin -->
  [CI](.github/workflows/ci.yml) runs full Linux checks except on changes outside
  `main` proven to touch only unshipped prose Markdown, where Linux runs
  `make ci-prose` and skips builds, tests and packaging with an explicit notice.
  For scope selection, the prior-run prerequisite applies only to `agent-main`
  pushes, not pull requests: an `agent-main` push needs the latest completed
  `push` or `workflow_dispatch` CI run on `agent-main` for its base commit to
  have succeeded. Native macOS runs only on `mac-ci` PRs and manual dispatches.
  Linux scope never selects native runs.
  <!-- ci-scope-summary:end -->
- Add `mac-ci` to version PRs and PRs touching `cw-sandbox`, `cw-supervise` or
  `cw-fs`, and optionally to other Mac-specific changes. Sandbox candidates need
  successful native evidence for the exact candidate revision; before tagging,
  verify a successful native job and gate on the exact release commit. A skipped
  check gives no coverage.

## Tests

- Regression tests through the public API, and the command outcomes a handoff lists:
  [STD-04](docs/standards/STD-04-testing-and-verification/STD-04.md) §R1, §R2, §R16.
- Host state in tests: [STD-03](docs/standards/STD-03-concurrency-and-process-safety/STD-03.md) §R20.

## Security review checklist

A security review checks each item whose surface the change touches, and refuses what it
cannot decide. A confirmed defect needs a regression test through the public API.

- **Redaction boundaries
  ([STD-05](docs/standards/STD-05-security-boundaries/STD-05.md) §R13, §R14).** A recognized
  credential stays masked wherever its value can end: a closing or escaped quote, a
  separator, LF, CRLF, the end of input, or the start of another credential. When the end is
  ambiguous, mask more. Check `Redactor::text` and `Stream` at every split, and text that has
  already been redacted.

## Updating adopted standards

The copies in `docs/standards/` are generated and read-only. Follow the
[standards maintenance guide](docs/standards-maintenance.md) to change the
declared set and regenerate them.

<!-- canon:begin -->
<!-- Managed by canon sync; edits inside this block are overwritten. -->
## Standards from the constellation canon

This repository adopts these standards from the `constellation` canon, vendored read-only in `docs/standards/` (each a directory: `STD-nn.md` holds the rules, `why.md` and `checks.md` the reasons and gates):

- `STD-02@16` — [STD-02.md](docs/standards/STD-02-architecture-and-errors/STD-02.md): Architecture and errors — layering, boundaries, typed errors, failure semantics, idiom and naming, logging, and test…
- `STD-03@3` — [STD-03.md](docs/standards/STD-03-concurrency-and-process-safety/STD-03.md): Concurrency and process safety — locks, channels, durable writes, state evolution, subprocess lifecycles, destructive…
- `STD-04@6` — [STD-04.md](docs/standards/STD-04-testing-and-verification/STD-04.md): Testing and verification — test design, hermetic tests, honest gates, docs as contracts, and evidence-based…
- `STD-05@3` — [STD-05.md](docs/standards/STD-05-security-boundaries/STD-05.md): Security boundaries — authority, filesystem containment, child environments, redaction, local network surfaces, supply…
- `STD-12@12` — [STD-12.md](docs/standards/STD-12-source-style/STD-12.md): Language and source style — names, layout and idiom, as a common core with one subgroup per language

Follow them; they are normative. To deviate from a rule, record a decision in this repository's design docs citing `STD-nn@<version> §Rn` and list it under `[[adopt.deviation]]` in `canon.toml`; never edit `docs/standards/` (`sh docs/standards/check.sh` enforces this).
Reviewers check every change against the adopted standards and report violations as `STD-nn §Rn` with file:line evidence.
If a vendored standards file is wrong, attach a patch for the canon to the task and stop; never sync from a local canon clone.
Profile: [rust, stateful]
Principles v1: [principles/principles.md](docs/standards/principles/principles.md)
<!-- canon:end -->
