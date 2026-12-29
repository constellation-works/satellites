<a name="satellites"></a>
<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/relay-lockup-dark.svg" />
    <img src="docs/assets/relay-lockup-light.svg" alt="Satellites" width="340" />
  </picture>
</h1>

General-purpose Rust crates spun out of [Orbit](https://github.com/constellation-works/orbit)
and the rest of the constellation-works tools, packaged for anyone to use. Each crate stands on
its own: no dependency on Orbit, its own docs and examples, and semver from its first release.

## Installation

Add the crate you need to your Rust project. For example, to use the file and locking helpers, run `cargo add cw-fs@0.1.1`.

## Crates

| Crate | What it does | Release |
|---|---|---|
| [cw-base](crates/cw-base) | One error type that keeps a unit's typed error whole, with its kind and code; a clock a test can pin; RFC 3339 timestamps | [0.1.1](https://crates.io/crates/cw-base/0.1.1) |
| [cw-fs](crates/cw-fs) | Durable, owner-only file access and one advisory lock with a deadline | [0.1.1](https://crates.io/crates/cw-fs/0.1.1) |
| [cw-testkit](crates/cw-testkit) | Test isolation for command-line tools: private temp roots, a child command with a cleared environment, and a golden-file harness | [0.1.1](https://crates.io/crates/cw-testkit/0.1.1) |
| [cw-supervise](crates/cw-supervise) | Run a child process in its own group with a required deadline, polite and forced stop attempts, a final sweep attempt if a child is spawned, and capped output | [0.1.2](https://crates.io/crates/cw-supervise/0.1.2) |
| [cw-git](crates/cw-git) | Bounded Git calls for one repository, with sealed and operator profiles and typed object reads | [0.2.0](https://crates.io/crates/cw-git/0.2.0) |
| [cw-sqlite](crates/cw-sqlite) | One private SQLite database: a writer or a reader per call, fixed pragmas, one write transaction, append-only migrations | [0.3.0](https://crates.io/crates/cw-sqlite/0.3.0) |
| [cw-app](crates/cw-app) | The one path from a CLI or MCP surface to a program's commands: the command context, the environment captured once, and an append-only audit log | [0.2.0](https://crates.io/crates/cw-app/0.2.0) |
| [cw-cli](crates/cw-cli) | What every command line repeats: one terminal decision, a payload-only stdout with borderless tables, errors with exit codes, logging to stderr, grouped root help | [0.2.0](https://crates.io/crates/cw-cli/0.2.0) |
| [cw-mcp](crates/cw-mcp) | A stdio MCP server over a list of typed, synchronous tools: input schemas derived from the input types, structured results, one mapping from an error to a tool error | [0.3.0](https://crates.io/crates/cw-mcp/0.3.0) |
| [cw-redact](crates/cw-redact) | Mask live secrets and credential shapes in text, UTF-8 streams, byte buffers and JSON | Unreleased |
| [cw-sandbox](crates/cw-sandbox) | Confine a child process: path rules, inherited descriptors, Linux Landlock and Bubblewrap, macOS Seatbelt and a call broker, by the [design](docs/design/process-sandbox/1_overview.md) | [0.2.1](https://crates.io/crates/cw-sandbox/0.2.1) |

## Design

The kit as a whole is designed in [docs/design/cw-kit](docs/design/cw-kit/1_overview.md); `cw-supervise` in [docs/design/cw-supervise](docs/design/cw-supervise/1_overview.md). Each crate's README is its reference.

## Development

`make ci-prose` runs the documentation and policy checks without Rust builds, test suites, or fixture compiles (`standards-check`, `architecture-map`, `readme-releases-test`, `advisor-gate-test`, `ci-scope-test`, `crate-keywords`, `crate-keywords-test`, `dependency-direction`, `mcp-private-runtime`, `source-style`).
`make ci-fast` is the pre-handoff gate (`ci-prose`, `minimum-test`, `fmt-check`). It does not build the workspace itself; `minimum-test` runs offline fixture compiles in temporary workspaces.
`make ci` runs the full shared checks (`ci-fast`, clippy, rustdoc, cargo-deny, tests, doctests, `examples-test`, `fresh-project-test`, `downstream-test`, and the hostile-environment run).

In [`.github/workflows/ci.yml`](.github/workflows/ci.yml), check selection follows the [`changes` job](.github/workflows/ci.yml):

- On pull requests outside `main` proven to change only unshipped prose Markdown (excluding build, test and shipped inputs), the required `ci (ubuntu-latest)` job runs `make ci-prose` and skips Rust builds, test suites, packaging, the release checks below, and native macOS CI with an explicit notice. This pull-request path requires no prior CI run.
- On `agent-main` pushes proven to change only unshipped prose Markdown (excluding build, test and shipped inputs, and requiring a passing prior CI run on `agent-main` for the pushed base), the required `ci (ubuntu-latest)` job runs `make ci-prose` and skips Rust builds, test suites, packaging, the release checks below, and native macOS CI with an explicit notice. The prior-run prerequisite applies only to `agent-main` pushes, not to pull requests.
- On pull requests outside `main` whose complete diff qualifies as portable but is not all-prose — portable non-prose files, including a mix of portable non-prose files with unshipped prose Markdown that is not a build input — `ci (macos-latest)` is skipped while `ci (ubuntu-latest)` runs full `make ci` and the release checks below. Such a mixed diff is not the all-prose fast path, so Linux does not run `make ci-prose` for it.
- On `agent-main` pushes that are not proven prose-only (including a prose-only candidate whose prior push is uncovered), if an already-running commit is superseded by a newer branch tip when `changes` completes, `macos-scoped` is skipped and the `ci (macos-latest)` gate fails closed with no native macOS runner, so a later prose-only push cannot treat the superseded commit as covered.
- Except for the superseded `agent-main` push above, build inputs, shipped crate Markdown, uncertain scope, `changes` failures, manual runs (`workflow_dispatch`), release pull requests to `main`, and pushes to `main` always run full `make ci`, native macOS CI, and the Linux release checks below. On `agent-main`, a newer push replaces a pending CI run at workflow level in dispatch order (so a delayed scope check cannot displace a newer pending run); on `main`, a newer push replaces a pending `macos-direct` run while Linux stays per commit. Runs already in progress are not cancelled.

Before a release, `make downstream CHECKOUT=<path>` shows what the change breaks in a program
that uses the crates, also when their new versions are not published yet. It clones the
program's last commit into a temporary directory, moves its pins to the versions here and runs
its tests; the checkout is only read. For another command, such as the program's own gates, call
`python3 -I scripts/downstream.py <path> make ci`. It exits 2 when the program could not be
prepared, for example because another crate it uses asks for an older version.

The Linux release checks on stable Rust are:

- `sh scripts/semver.sh` runs cargo-semver-checks 0.52.0 with no explicit baseline version.
  For each published crate it takes the version from Cargo.toml as a ceiling and chooses
  the baseline from crates.io at or below it: the highest non-yanked stable release, or,
  if none qualifies, the highest remaining eligible version (it errors if there is none).
  There is no same-compatible-series limit, so a crate versioned 0.2.0 whose only
  published release is 0.1.0 still compares against 0.1.0 across the breaking bump.
  Only cw-redact can lack a baseline. It is left out only on a crates.io 404.
  A deliberate break needs
  a migration note in the crate README and Daniel's approval for a breaking version bump
  (for example, 0.1 to 0.2). There is no skip label.
- `cargo package --workspace --locked` builds the unpacked archives, including unreleased crates.
- Rust 1.89.0 runs nextest across all targets and runs doctests against the committed lockfile.
- `python3 -I scripts/minimum.py` builds libraries and tests with the lowest simultaneous
  direct registry versions. A temporary workspace member pins the floors from Cargo metadata.
  Transitive dependencies use `scripts/minimum.lock`. After changing bounds, run with
  `--refresh` on Rust 1.96.0, review the lockfile diff and run with `--deny` before committing.
  Unsupported version requirements fail the check.

The [advisories workflow](.github/workflows/advisories.yml) runs `make deny` and checks
the minimum graph on agent-main at 06:23 UTC daily. Failures appear in GitHub Actions.

## License

MIT. See [LICENSE](LICENSE).
