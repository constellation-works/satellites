.PHONY: help build test examples-test fresh-project-test hostile-env-test fmt fmt-check clippy doc deny standards-check architecture-map crate-keywords crate-keywords-test readme-releases-test dependency-direction mcp-private-runtime source-style advisor-gate-test ci-scope-test minimum-test downstream downstream-test ci-prose ci-fast ci-lint ci redact-bench clean cleanup-branches cleanup-branches-confirm

CARGO ?= cargo
# GNU Make labels assignments from inherited MAKEFLAGS as command line.
# Only the separate confirmation goal selects destructive cleanup.
export PLAN
# Every build uses the committed Cargo.lock as is; a stale lock fails instead
# of being rewritten (STD-05 R23).
LOCKED := --locked
# `STANDARDS_STRICT=1` makes a missing docs/standards/ a failure (CI sets it).
STANDARDS_STRICT ?=
# GitHub Actions sets CI=true. There a missing gate tool fails the gate;
# locally it warns and skips or falls back (STD-04 R10).
CI ?=
# Cargo refuses a virtual workspace with no members, so until the first crate
# lands every cargo target is a no-op that says so.
CRATES := $(wildcard crates/*/Cargo.toml)
ifeq ($(CRATES),)
$(info no crates yet: cargo steps are skipped)
CARGO := true
endif

# $(call missing_tool,<tool>,<what it provides>): fail under CI, else warn.
define missing_tool
	if [ "$(CI)" = "true" ]; then \
		echo "error: $(1) is not installed; CI requires it for $(2)." >&2; exit 1; \
	fi; \
	echo "warning: $(1) not installed; continuing without $(2) (CI requires it)." >&2; \
	echo "         install: cargo install $(1) --locked" >&2
endef

help:
	@echo "satellites make targets"
	@echo ""
	@echo "  make ci-prose         Documentation and policy checks run on proven prose-only changes (no Rust builds or test suites): standards-check, architecture-map, readme-releases-test, advisor-gate-test, ci-scope-test, crate-keywords, crate-keywords-test, dependency-direction, mcp-private-runtime, source-style"
	@echo "  make ci-fast          Pre-handoff gate (no workspace build; minimum-test runs offline fixture compiles): ci-prose, minimum-test, fmt-check"
	@echo "  make ci-lint          clippy -D warnings (STD-12 lints included), rustdoc -D warnings, cargo-deny (skipped locally if not installed)"
	@echo "  make test             All tests (nextest when installed, else cargo test) + doctests"
	@echo "  make examples-test    Every example but cw-sandbox's, run under umask 022 and 002"
	@echo "  make fresh-project-test  Every example built in an empty project from its README's cargo add lines"
	@echo "  make downstream CHECKOUT=<path>  Test a program that uses the crates against this checkout"
	@echo "  make hostile-env-test The tests under a hostile HOME, TMPDIR and XDG_*"
	@echo "  make standards-check  Run the vendored standards check (docs/standards/check.sh)"
	@echo "  make architecture-map    Check ARCHITECTURE.md maps every crate and top-level module"
	@echo "  make crate-keywords   Check keyword length before publishing to crates.io"
	@echo "  make dependency-direction  Check which kit crates each crate may depend on"
	@echo "  make mcp-private-runtime   Check that cw-mcp's public API names no rmcp or tokio type"
	@echo "  make source-style     STD-12 source style: singular names, blank lines, line width, use groups, item order"
	@echo "  make ci               Shared check suite: everything above (ci-fast + ci-lint + test + examples-test + fresh-project-test + downstream-test + hostile-env-test)"
	@echo "                        Linux CI runs more after make ci (.github/workflows/ci.yml). Pull requests"
	@echo "                        outside main proven to change only unshipped prose Markdown, and agent-main"
	@echo "                        pushes proven to change only unshipped prose Markdown with a passing prior"
	@echo "                        CI run on agent-main for the pushed base, run make ci-prose on Linux instead"
	@echo "                        and skip Rust builds, test suites, packaging, release checks and native"
	@echo "                        macOS CI with an explicit notice; the prior-run prerequisite applies only"
	@echo "                        to agent-main pushes, not pull requests. Build inputs, shipped crate"
	@echo "                        Markdown, uncertain scope, manual runs and main release checks run make ci,"
	@echo "                        macOS CI, and the full Linux release set, except that a superseded"
	@echo "                        agent-main push that is not proven prose-only skips macos-scoped and fails"
	@echo "                        closed at ci (macos-latest) with no native macOS runner:"
	@echo "                        sh scripts/semver.sh, cargo package --workspace --locked,"
	@echo "                        python3 -I scripts/minimum.py --deny (minimum-graph advisory check),"
	@echo "                        python3 -I scripts/minimum.py (minimum-dependency build), and Rust 1.89.0 nextest + doctests"
	@echo "  make redact-bench     Run the standalone cw-redact baseline (network and builds)"
	@echo "  make build | fmt | clean"
	@echo "  make cleanup-branches          Preview owned targets. PLAN=<fresh file> writes a new plan."
	@echo "                                 STAGED and IGNORED mark retained worktrees. Preview succeeds."
	@echo "  make cleanup-branches-confirm  DESTRUCTIVE. PLAN=<file> applies a saved plan. CONFIRM=1 has no effect."
	@echo "                                 Staged or ignored files keep the worktree and fail confirmed cleanup."
	@echo "                                 Save unique commits as recovery refs and unstaged edits and untracked files as patches."
	@echo "                                 Never run during an Orbit drain."

build:
	$(CARGO) build --workspace $(LOCKED)

fmt:
	$(CARGO) fmt --all

# STD-12 R11: rustfmt on the stable toolchain is the layout gate, and
# rustfmt.toml sets only stable options: stable rustfmt warns about an
# unstable one and ignores it, so that warning fails the gate. Its stderr is
# kept in target/ for the check.
fmt-check:
	@set -e; mkdir -p target; log=target/fmt-check.log; \
	status=0; $(CARGO) fmt --all -- --check 2>"$$log" || status=$$?; \
	cat "$$log" >&2; \
	if grep -qi 'unstable features are only available in nightly' "$$log"; then \
		echo "error: rustfmt.toml sets an option that is unstable on this toolchain (STD-12 R11)" >&2; exit 1; \
	fi; \
	exit $$status

clippy:
	$(CARGO) clippy --workspace --all-targets $(LOCKED) -- -D warnings

# Every public item is documented and its docs build without a warning.
doc:
	RUSTDOCFLAGS="-D warnings" $(CARGO) doc --workspace --no-deps $(LOCKED)

# Supply chain (STD-02 R23, STD-05 R23/R24): advisories, licenses, sources.
deny:
	@set -e; if $(CARGO) deny --version >/dev/null 2>&1; then \
		advisory_db="$${CARGO_HOME:-$$HOME/.cargo}/advisory-dbs"; \
		parent="$$advisory_db"; \
		while [ ! -e "$$parent" ] && [ ! -L "$$parent" ]; do parent=$$(dirname "$$parent"); done; \
		if [ -d "$$parent" ] && [ -w "$$parent" ] && [ -x "$$parent" ] \
			&& { [ ! -e "$$advisory_db/db.lock" ] || [ -w "$$advisory_db/db.lock" ]; }; then \
			$(CARGO) deny check; \
		else \
			mkdir -p target/cargo-deny; \
			config=$$(mktemp target/cargo-deny/config.XXXXXXXX); \
			trap 'rm "$$config"' EXIT; \
			awk '{print} /^\[advisories\]$$/ {print "db-path = \"target/cargo-deny/advisory-dbs\""}' deny.toml > "$$config"; \
			$(CARGO) deny check --config "$$config"; \
		fi; \
	else \
		$(call missing_tool,cargo-deny,the supply-chain check); \
	fi

# nextest enforces per-test timeouts (STD-03 R21/R22); plain cargo test does
# not, so the fallback says so. nextest does not run doctests, so they are a
# second leg. A run that finds no test fails, so a filter or a build change
# that drops every test cannot pass silently.
test:
	./scripts/tests/cleanup-branches.sh
	python3 -I -B scripts/tests/fresh_project_test.py
	@if $(CARGO) nextest --version >/dev/null 2>&1; then \
		$(CARGO) nextest run --workspace --all-targets $(LOCKED) --no-tests=fail; \
	else \
		$(call missing_tool,cargo-nextest,per-test timeouts); \
		$(CARGO) test --workspace --all-targets $(LOCKED); \
	fi
ifneq ($(filter Linux Darwin,$(shell uname -s)),)
	@# Keep the normal broker suite above on its production feature set.
	@if $(CARGO) nextest --version >/dev/null 2>&1; then \
		$(CARGO) nextest run -p cw-sandbox --features test-support --test broker $(LOCKED) --no-tests=fail test_ancestor; \
	else \
		$(CARGO) test -p cw-sandbox --features test-support --test broker $(LOCKED) test_ancestor; \
	fi
endif
	$(CARGO) test --workspace --doc $(LOCKED)

# The examples as a reader runs them, under umask 022 and 002.
examples-test:
	$(CARGO) build --workspace --examples $(LOCKED)
	python3 -I -B scripts/tests/examples.py "$${CARGO_TARGET_DIR:-target}/debug/examples"

# The examples again in empty projects, as a reader of a README builds them,
# with the packed crates in place of the published ones. Package into a fresh
# run directory so stale archives in target/packages/package cannot collide.
fresh-project-test:
	@set -e; mkdir -p target/packages; \
	packages=$$(mktemp -d target/packages/run.XXXXXXXX); \
	trap 'rm -rf "$$packages"' EXIT; \
	trap 'exit 130' INT; \
	trap 'exit 143' TERM; \
	$(CARGO) package --workspace $(LOCKED) --no-verify --allow-dirty --target-dir "$$packages"; \
	python3 -I -B scripts/tests/fresh_project.py "$$packages/package"

# A program that uses the crates, built and tested against this checkout. Run
# it for each program you know before a release:
#   make downstream CHECKOUT=../some-program
downstream:
	@test -n "$(CHECKOUT)" || { echo "usage: make downstream CHECKOUT=<path of the program's checkout>" >&2; exit 2; }
	python3 -I -B scripts/downstream.py --target-dir target/downstream "$(CHECKOUT)"

downstream-test:
	python3 -I -B scripts/tests/downstream_test.py

# The tests again under a read-only decoy HOME and XDG_* and an awkward
# TMPDIR, checking the host side afterwards (STD-03 R20). cargo test, not
# nextest, so the gate runs where nextest is not installed.
hostile-env-test:
	./scripts/tests/hostile-env-test.sh
	./scripts/hostile-env-test.sh $(CARGO) test --workspace --all-targets $(LOCKED)

# Canon's `canon sync` generates the read-only docs/standards/ tree and
# check.sh. See docs/standards-maintenance.md for the declare-then-vendor steps.
standards-check:
	@if [ -f docs/standards/check.sh ]; then \
		sh docs/standards/check.sh; \
	elif [ "$(STANDARDS_STRICT)" = "1" ]; then \
		echo "error: standards not vendored (no docs/standards/check.sh)." >&2; \
		exit 1; \
	else \
		echo "warning: standards not vendored (no docs/standards/check.sh); skipping." >&2; \
	fi

# ARCHITECTURE.md maps every crate and top-level module, every path it
# names exists, and every unit has a doc comment (STD-02 R43). No compile.
# Invoked directly so its bash shebang runs (like the template's structure
# target): sh on some runners is dash, where the script's crate glob cannot
# run and the gate would silently skip.
architecture-map:
	./scripts/check-architecture-map.sh

# Cargo's dry run can succeed with keywords the registry rejects.
crate-keywords:
	@metadata=$$($(CARGO) metadata $(LOCKED) --no-deps --format-version 1) && \
		printf '%s\n' "$$metadata" | jq -e 'all(.packages[]; .name as $$name | all(.keywords[]; if length > 20 then error("\($$name) keyword must be at most 20 characters: \(.)") else true end))' >/dev/null

crate-keywords-test:
	./scripts/tests/check-crate-keywords.sh

# README crate links name published versions; explain a release lag from the workspace package.
readme-releases-test:
	./scripts/tests/check-readme-releases.sh
	./scripts/tests/readme-release-fixtures.sh

# The kit crates depend on each other only as the script's table allows,
# cw-base names no file, environment or process API, and cw-cli asks about
# terminal state only in src/terminal/. No compile. The file, environment and
# process items the other crates may not use are clippy.toml's (ci-lint).
dependency-direction:
	sh scripts/check-dependency-direction.sh

# cw-mcp keeps its MCP SDK and its runtime out of every public signature.
# No compile.
mcp-private-runtime:
	sh scripts/check-mcp-private-runtime.sh

# STD-12: singular names (R1) and the source style rustfmt cannot check on the
# stable toolchain (R12 blank lines, R13 line width, R16 one module per `use`,
# R19 `rustfmt::skip` reason, R21 a type beside its impls, R22 impl member
# order, R26 no `super::super`, R27 `use` groups). The scripts are the
# constellation template's, unchanged; no compile. The clippy lints (R14
# one-letter names, R15 glob imports, R18 docs, R20 item order, R23 struct
# literal order) run in clippy, under ci-lint.
source-style:
	./scripts/check-singular-names.sh
	./scripts/check-source-style.sh

# Pre-handoff gate for agents: no workspace build; minimum-test runs offline
# fixture compiles (cargo build --locked --workspace --tests in temp
# workspaces via scripts/minimum.py) (STD-04 R12).
advisor-gate-test:
	python3 -I -B scripts/tests/advisor_gate_test.py

ci-scope-test:
	python3 -I -B scripts/tests/ci-scope-test.py

minimum-test:
	python3 -I -B scripts/tests/minimum_test.py

# Documentation and policy checks run on proven prose-only changes (STD-04 R32):
# no Rust builds, test suites or fixture compiles.
ci-prose: standards-check architecture-map readme-releases-test advisor-gate-test ci-scope-test crate-keywords crate-keywords-test dependency-direction mcp-private-runtime source-style

# Pre-handoff gate for agents: no workspace build; minimum-test runs offline
# fixture compiles (cargo build --locked --workspace --tests in temp
# workspaces via scripts/minimum.py) (STD-04 R12).
ci-fast: ci-prose minimum-test fmt-check

ci-lint: clippy doc deny

# Shared check suite. Linux CI runs make ci-prose instead on pull requests
# outside main proven to change only unshipped prose Markdown, and on
# agent-main pushes proven to change only unshipped prose Markdown with a
# passing prior CI run on agent-main for the pushed base (the prior-run
# prerequisite applies only to agent-main pushes, not pull requests), skipping
# Rust builds, test suites, packaging, release checks and native macOS CI with
# an explicit notice. A superseded agent-main push that is not proven prose-only
# runs the full Linux checks but skips macos-scoped and fails closed at
# ci (macos-latest) with no native macOS runner. Otherwise Linux CI adds semver,
# package, minimum-dependency and Rust 1.89 checks after `make ci` in
# .github/workflows/ci.yml.
ci: ci-fast ci-lint test examples-test fresh-project-test downstream-test hostile-env-test

redact-bench:
	PYTHONDONTWRITEBYTECODE=1 python3 scripts/redact-bench/bench.py

clean:
	$(CARGO) clean

# Preview succeeds for staged and ignored files. Confirmation retains those
# trees and fails. Save unique commits and patch unstaged and untracked files
# before removing eligible targets. Never confirm during an Orbit drain.
cleanup-branches:
	./scripts/cleanup-branches.sh $${PLAN:+--write-plan "$$PLAN"}

cleanup-branches-confirm:
	./scripts/cleanup-branches.sh --confirm $${PLAN:+--plan "$$PLAN"}
