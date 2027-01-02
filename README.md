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

Add the crate you need to your Rust project. For example, to use the file and locking helpers, run `cargo add cw-fs@0.1.2`.

## Crates

| Crate | What it does | Release |
|---|---|---|
| [cw-base](crates/cw-base) | One error type that keeps a unit's typed error whole, with its kind and code; a clock a test can pin; RFC 3339 timestamps | [0.1.1](https://crates.io/crates/cw-base/0.1.1) |
| [cw-fs](crates/cw-fs) | Durable, owner-only file access and one advisory lock with a deadline | [0.1.2](https://crates.io/crates/cw-fs/0.1.2) |
| [cw-testkit](crates/cw-testkit) | Test isolation for command-line tools: private temp roots, a child command with a cleared environment, and a golden-file harness | [0.1.1](https://crates.io/crates/cw-testkit/0.1.1) |
| [cw-supervise](crates/cw-supervise) | Run a child process in its own group with a required deadline, polite and forced stop attempts, a final sweep attempt if a child is spawned, and capped output | [0.1.2](https://crates.io/crates/cw-supervise/0.1.2) |
| [cw-git](crates/cw-git) | Bounded Git calls for one repository, with sealed and operator profiles and typed object reads | [0.2.0](https://crates.io/crates/cw-git/0.2.0) |
| [cw-sqlite](crates/cw-sqlite) | One private SQLite database: a writer or a reader per call, fixed pragmas, one write transaction, append-only migrations | [0.3.0](https://crates.io/crates/cw-sqlite/0.3.0) |
| [cw-app](crates/cw-app) | The one path from a CLI or MCP surface to a program's commands: the command context, the environment captured once, and an append-only audit log | [0.2.0](https://crates.io/crates/cw-app/0.2.0) |
| [cw-cli](crates/cw-cli) | What every command line repeats: one terminal decision, a payload-only stdout with borderless tables, errors with exit codes, logging to stderr, grouped root help | [0.2.0](https://crates.io/crates/cw-cli/0.2.0) |
| [cw-mcp](crates/cw-mcp) | A stdio MCP server over a list of typed, synchronous tools: input schemas derived from the input types, structured results, one mapping from an error to a tool error | [0.3.0](https://crates.io/crates/cw-mcp/0.3.0) |
| [cw-redact](crates/cw-redact) | Mask live secrets and credential shapes in text, UTF-8 streams, byte buffers and JSON | Unreleased |
| [cw-sandbox](crates/cw-sandbox) | Confine a child process: path rules, inherited descriptors, Linux Landlock and Bubblewrap, macOS Seatbelt and a call broker, by the [design](docs/design/process-sandbox/1_overview.md) | [0.3.0](https://crates.io/crates/cw-sandbox/0.3.0) |

## Design

The kit as a whole is designed in [docs/design/cw-kit](docs/design/cw-kit/1_overview.md); `cw-supervise` in [docs/design/cw-supervise](docs/design/cw-supervise/1_overview.md). Each crate's README is its reference.

## Development

`make ci-prose` runs the documentation and policy checks without Rust builds, Rust test suites, or fixture compiles (`standards-check`, `architecture-map`, `readme-releases-test`, `advisor-gate-test`, `ci-scope-test`, `crate-keywords`, `crate-keywords-test`, `dependency-direction`, `mcp-private-runtime`, `architecture-checks-test`, `source-style`).
`make ci-fast` is the pre-handoff gate (`ci-prose`, `minimum-test`, `fmt-check`, `make-gates-test`). It does not build the workspace itself; `minimum-test` runs offline fixture compiles in temporary workspaces.
`make ci` runs the full shared checks (`ci-fast`, clippy, rustdoc, cargo-deny, tests, doctests, `examples-test`, `fresh-project-test`, `downstream-test`, and the hostile-environment run).

Both example checks use Cargo's target names. Examples must have unique names across the workspace
because the runtime check uses a shared build directory. Keep target sources under each crate's
`examples/` so the fresh-project check can copy them at their original paths, including
`examples/<name>/main.rs`.

<!-- ci-scope-summary:begin -->
[CI](.github/workflows/ci.yml) runs full Linux checks except on changes outside `main`
proven to touch only unshipped prose Markdown, where Linux runs `make ci-prose` and
skips builds, tests and packaging with an explicit notice. For scope selection, the
prior-run prerequisite applies only to `agent-main` pushes, not pull requests: an
`agent-main` push needs the latest completed `push` or `workflow_dispatch` CI run on
`agent-main` for its base commit to have succeeded. Native macOS runs only on `mac-ci`
PRs and manual dispatches. Linux scope never selects native runs.
<!-- ci-scope-summary:end -->

Full Linux runs execute the shared suite and the release checks below. Build inputs,
shipped files, mixed changes, uncertain scope and manual runs keep full Linux checks.
A newer integration push replaces a pending push in dispatch order.

The only required CI check for `agent-main` is `ci (ubuntu-latest)`. We reserve scarce
macOS runners for explicit requests and release verification. Without `mac-ci` on a PR
or a manual dispatch, GitHub reports the macOS jobs as skipped, even when uncertain
scope or missing base coverage triggers the full Linux suite.

Apply the label to the version PR before the final push. PRs touching `cw-sandbox`,
`cw-supervise` or `cw-fs` must carry `mac-ci` from the start. Use it for other
Mac-specific changes as needed. A label change alone starts no job. Push or
reopen the PR to pick up the label, or dispatch CI manually on the branch.
The [sandbox design](docs/design/process-sandbox/2_design.md#9-tests-in-satellites)
also requires successful native evidence for the exact candidate revision.

Before tagging, dispatch `ci.yml` on the release branch and verify the run's SHA
matches the exact commit to tag. Require success from the native
`ci (macos-latest, direct)` job and its `ci (macos-latest)` gate. A skipped check
or a successful branch push gives no macOS evidence. Repeat if the commit changes.

Before a release, `make downstream CHECKOUT=<path>` shows what the change breaks in a program
that uses the crates, also when their new versions are not published yet. It clones the
program's last commit into a temporary directory and updates single-line crates.io version
requirements in package, target and workspace dependency tables in regular manifest files.
Before running tests, it requires Cargo to resolve at least one dependency from this checkout
and checks the manifest path of every resolved package with a matching name. The program's
checkout is only read.
For another command, such as the program's own gates, call
`python3 -I scripts/downstream.py <path> make ci`. It exits 2 if preparation fails, including
when a matching package resolves to a different source or path.

By default the clone goes under the system temporary directory (`$TMPDIR`, such as `/tmp` or
`/private/tmp`). Pass `--scratch-dir <dir>` when the program runs a sandbox in its tests, such as
one built on `cw-sandbox`: sandbox profiles treat the temporary directories specially, so a clone
there can fail tests for a reason that has nothing to do with the crates. `<dir>` must already
exist and should lie outside the temporary directories. The clone's own temporary directory is
made inside it and removed afterwards, and `<dir>` stays. Keep `--target-dir` out of the temporary
directories too. The command keeps the caller's `TMPDIR`, so no `env -u TMPDIR` wrapper is needed:

```sh
mkdir -p ~/downstream
python3 -I scripts/downstream.py --scratch-dir ~/downstream --target-dir ~/downstream/target <path> make ci
```

`make downstream` does not pass `--scratch-dir`; call the script directly for this.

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
