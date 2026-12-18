#!/bin/sh
set -eu

# Regression fixtures for check-readme-releases.sh: the guard must read
# package name/version as TOML (tomllib), not by scanning lines.
repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
checker="$repo_root/scripts/tests/check-readme-releases.sh"

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT INT TERM

# Fixture 1: unchanged package version with an inline comment must pass.
mkdir -p "$tmp/inline/crates/cw-cli"
cat >"$tmp/inline/crates/cw-cli/Cargo.toml" <<'TOML'
[package]
name = "cw-cli"
version = "0.1.1" # released
description = "Fixture crate."
TOML
cat >"$tmp/inline/README.md" <<'MD'
| [cw-cli](crates/cw-cli) | Fixture crate | [0.1.1](https://crates.io/crates/cw-cli/0.1.1) |
MD

if output=$("$checker" "$tmp/inline" 2>&1); then
  status=0
else
  status=$?
fi
if [ "$status" -ne 0 ]; then
  printf 'inline-comment fixture: expected exit 0, got %s:\n%s\n' "$status" "$output" >&2
  exit 1
fi
case "$output" in
  *"matches package 0.1.1 and crates.io 0.1.1"*) ;;
  *)
    printf 'inline-comment fixture: missing match message:\n%s\n' "$output" >&2
    exit 1
    ;;
esac

# Fixture 2: a version-like line inside a multiline description must not
# make a stale README row pass without the required lag note.
mkdir -p "$tmp/decoy/crates/cw-cli"
cat >"$tmp/decoy/crates/cw-cli/Cargo.toml" <<'TOML'
[package]
name = "cw-cli"
version = "0.1.1"
description = """
A fixture description.
version = "0.1.0"
More text.
"""
TOML
cat >"$tmp/decoy/README.md" <<'MD'
| [cw-cli](crates/cw-cli) | Fixture crate | [0.1.0](https://crates.io/crates/cw-cli/0.1.0) |
MD

if output=$("$checker" "$tmp/decoy" 2>&1); then
  status=0
else
  status=$?
fi
if [ "$status" -eq 0 ]; then
  printf 'multiline-description fixture: expected failure, got exit 0:\n%s\n' "$output" >&2
  exit 1
fi
case "$output" in
  *"matches package 0.1.0"*)
    printf 'multiline-description fixture: decoy version was accepted:\n%s\n' "$output" >&2
    exit 1
    ;;
esac
case "$output" in
  *"package is 0.1.1, published release is 0.1.0"*) ;;
  *)
    printf 'multiline-description fixture: missing downgrade message:\n%s\n' "$output" >&2
    exit 1
    ;;
esac

printf 'readme-release fixtures passed (inline comment accepted, description decoy rejected)\n'
