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
- In CI (`.github/workflows/ci.yml`), pull requests outside `main` proven to change only unshipped
  prose Markdown (excluding build, test and shipped inputs; no prior CI run is required on this
  path) and `agent-main` pushes proven to change only unshipped prose Markdown (excluding build,
  test and shipped inputs, and requiring a passing prior CI run on `agent-main` for the pushed
  base) run `make ci-prose` (documentation and policy checks only) under `ci (ubuntu-latest)` and
  skip Rust builds, test suites, packaging, Linux release checks and native macOS CI with an
  explicit notice. The prior-run prerequisite applies only to `agent-main` pushes, not to pull
  requests. Pull requests outside `main` whose complete diff qualifies as portable but is not
  all-prose — portable non-prose files, including a mix of portable non-prose files with unshipped
  prose Markdown that is not a build input — skip macOS while Linux runs full `make ci` and
  release checks, not the `make ci-prose` fast path. Except for the superseded-push exception
  below, uncertain or uncovered changes, `changes` failures, manual runs (`workflow_dispatch`),
  release pull requests to `main` and pushes to `main` always run full `make ci`, native macOS CI
  and Linux release checks. On `agent-main`, a newer push replaces a pending CI run at workflow
  level in dispatch order (so a delayed scope check cannot displace a newer pending run; an
  already-running push that is not proven prose-only, including an uncovered prose-only
  candidate, and observes a newer branch tip skips `macos-scoped` and fails closed at
  `ci (macos-latest)` with no native macOS runner, so a later push cannot treat the superseded
  commit as covered). On `main`, a newer push replaces a pending `macos-direct` run while Linux
  stays per commit. Runs already in progress are not cancelled.

## Tests

- Regression tests through the public API, and the command outcomes a handoff lists:
  [STD-04](docs/standards/STD-04-testing-and-verification/STD-04.md) §R1, §R2, §R16.
- Host state in tests: [STD-03](docs/standards/STD-03-concurrency-and-process-safety/STD-03.md) §R20.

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
