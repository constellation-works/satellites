.PHONY: help build test examples-test fresh-project-test hostile-env-test fmt fmt-check clippy doc deny standards-check architecture-map crate-keywords crate-keywords-test readme-releases-test dependency-direction mcp-private-runtime source-style advisor-gate-test ci-scope-test minimum-test downstream downstream-test ci-prose ci-fast ci-lint ci redact-bench clean cleanup-branches cleanup-branches-confirm
.PHONY: architecture-checks-test make-gates-test

CARGO ?= cargo
# GNU Make labels assignments from inherited MAKEFLAGS as command line.
# Only the separate confirmation goal selects destructive cleanup.
export PLAN CHECKOUT
# Every build uses the committed Cargo.lock as is; a stale lock fails instead
# of being rewritten (STD-05 R23).
LOCKED := --locked
# GitHub Actions sets CI=true. There a missing gate tool fails the gate;
# locally nextest falls back to cargo test (STD-04 R10).
CI ?=
# Cargo refuses a virtual workspace with no members, so until the first crate
# lands every cargo target is a no-op that says so.
CRATES := $(wildcard crates/*/Cargo.toml)
ifeq ($(CRATES),)
$(info no crates yet: cargo steps are skipped)
CARGO := true
endif

# Exact gate tool versions pinned in .github/workflows/ci.yml (STD-05 R23/R29).
CARGO_DENY_VERSION := 0.19.9
CARGO_NEXTEST_VERSION := 0.9.136

# $(call missing_tool,<tool>,<version>,<what it provides>): fail under CI, else warn.
define missing_tool
	if [ "$(CI)" = "true" ]; then \
		echo "error: $(1) $(2) is not installed; CI requires it for $(3)." >&2; exit 1; \
	fi; \
	echo "warning: $(1) not installed; continuing without $(3) (CI requires $(1) $(2))." >&2; \
	echo "         required tool: $(1) $(2) (pinned in .github/workflows/ci.yml)" >&2
endef

help:
	@echo "satellites make targets"
	@echo ""
	@echo "  make ci-prose         Documentation and policy checks run on proven prose-only changes (no Rust builds or Rust test suites): standards-check, architecture-map, readme-releases-test, advisor-gate-test, ci-scope-test, crate-keywords, crate-keywords-test, dependency-direction, mcp-private-runtime, architecture-checks-test, source-style"
	@echo "  make ci-fast          Pre-handoff gate (no workspace build; minimum-test runs offline fixture compiles): ci-prose, minimum-test, fmt-check, make-gates-test"
	@echo "  make ci-lint          clippy -D warnings (STD-12 lints included), rustdoc -D warnings, cargo-deny (required)"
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
	@echo "  make source-style     STD-12 R1 singular names and offline layout/names checker tests (layout runs in standards-check)"
	@echo "  make ci               Shared check suite: ci-fast + ci-lint + test + examples-test + fresh-project-test + downstream-test + hostile-env-test"
	@echo "                        Linux CI runs more after make ci (.github/workflows/ci.yml)."
	@echo "                        CI scope:"
	@echo "                          CI runs full Linux checks except on changes outside main proven to touch only"
	@echo "                          unshipped prose Markdown, where Linux runs make ci-prose and skips builds, tests"
	@echo "                          and packaging with an explicit notice. For scope selection, the prior-run"
	@echo "                          prerequisite applies only to agent-main pushes, not pull requests: an agent-main"
	@echo "                          push needs the latest completed push or workflow_dispatch CI run on agent-main"
	@echo "                          for its base commit to have succeeded. Native macOS runs only on mac-ci PRs and"
	@echo "                          manual dispatches. Linux scope never selects native runs."
	@echo "                        Before tagging, verify native success on the exact release commit."
	@echo "                        Full Linux CI also runs the following checks:"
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
# kept in a separate temporary log for each check.
fmt-check:
	@set -e; mkdir -p target; log=$$(mktemp target/fmt-check.XXXXXXXX); trap 'rm "$$log"' EXIT; \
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
			$(CARGO) deny --locked check; \
		else \
			mkdir -p target/cargo-deny; \
			config=$$(mktemp target/cargo-deny/config.XXXXXXXX); \
			trap 'rm "$$config"' EXIT; \
			awk '{print} /^\[advisories\]$$/ {print "db-path = \"target/cargo-deny/advisory-dbs\""}' deny.toml > "$$config"; \
			$(CARGO) deny --locked check --config "$$config"; \
		fi; \
	else \
		echo "error: cargo-deny $(CARGO_DENY_VERSION) is required for the supply-chain check (pinned in .github/workflows/ci.yml)." >&2; exit 1; \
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
		$(call missing_tool,cargo-nextest,$(CARGO_NEXTEST_VERSION),per-test timeouts); \
		$(CARGO) test --workspace --all-targets $(LOCKED); \
	fi
ifneq ($(filter Linux Darwin,$(shell uname -s)),)
	@# Keep the normal broker suite above on its production feature set.
	@if $(CARGO) nextest --version >/dev/null 2>&1; then \
		$(CARGO) nextest run -p cw-sandbox --features test-support --test broker $(LOCKED) --no-tests=fail test_ancestor; \
	else \
		tests=$$($(CARGO) test -p cw-sandbox --features test-support --test broker $(LOCKED) test_ancestor -- --list) || exit $$?; \
		printf '%s\n' "$$tests" | grep -q '^test_ancestor.*: test$$' || { echo "error: no test_ancestor broker tests selected" >&2; exit 1; }; \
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
	@test -n "$$CHECKOUT" || { echo "usage: make downstream CHECKOUT=<path of the program's checkout>" >&2; exit 2; }
	python3 -I -B scripts/downstream.py --target-dir target/downstream -- "$$CHECKOUT"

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
	else \
		echo "error: standards not vendored (no docs/standards/check.sh)." >&2; \
		exit 1; \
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

architecture-checks-test:
	sh scripts/tests/architecture-checks.sh

# STD-12: singular names (R1) and offline tests covering the shared layout
# checker (run by standards-check via docs/standards/check.sh) and
# check-singular-names.sh. No compile. The clippy lints (R14 one-letter names,
# R15 glob imports, R18 docs, R20 item order, R23 struct literal order) run in
# clippy, under ci-lint.
source-style:
	./scripts/check-singular-names.sh
	python3 -I -B scripts/tests/source-style-test.py

# Advisor review gate fixture checks.
advisor-gate-test:
	python3 -I -B scripts/tests/advisor_gate_test.py

ci-scope-test:
	python3 -I -B scripts/tests/ci-scope-test.py

minimum-test:
	python3 -I -B scripts/tests/minimum_test.py

# Documentation and policy checks run on proven prose-only changes (STD-04 R32):
# no Rust builds, Rust test suites or fixture compiles.
ci-prose: standards-check architecture-map readme-releases-test advisor-gate-test ci-scope-test crate-keywords crate-keywords-test dependency-direction mcp-private-runtime architecture-checks-test source-style

make-gates-test:
	python3 -I -B scripts/tests/make_gates_test.py

# Pre-handoff gate for agents: no workspace build; minimum-test runs offline
# fixture compiles (cargo build --locked --workspace --tests in temp
# workspaces via scripts/minimum.py) (STD-04 R12).
ci-fast: ci-prose minimum-test fmt-check make-gates-test

ci-lint: clippy doc deny

# Shared check suite. For CI scope selection and extra Linux release checks,
# see `make help` above, README.md and .github/workflows/ci.yml.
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
