#!/bin/sh
# check-mcp-private-runtime.sh — cw-mcp's public API names no type of its
# MCP SDK (rmcp) or its async runtime (tokio), so a project depends on
# neither and either can change without a breaking release.
#
# Usage: sh scripts/check-mcp-private-runtime.sh [repository-root]
# Exit status: 0 = kept private, 1 = a violation, 2 = cannot run.
#
# Two rules, which together with the compiler close the boundary:
#   1. Only crates/cw-mcp/src/wire/ names `rmcp` or `tokio`.
#   2. Nothing in wire/ is plain `pub`: everything there is `pub(crate)` or
#      narrower. The compiler refuses a re-export of a `pub(crate)` item,
#      and the workspace's `-D warnings` refuses one in a public signature
#      (`private_interfaces`), so nothing from wire/ reaches the public API.
# Line comments are not searched, so documentation may name either crate.
# No compile. Needs find, sort and awk.

set -u

root=${1:-$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)} || exit 2
src="$root/crates/cw-mcp/src"
[ -d "$src" ] || { printf 'mcp private runtime: cannot run: no %s\n' "$src" >&2; exit 2; }

status=0
fail() {
  printf 'mcp private runtime: FAIL: %s\n' "$1" >&2
  status=1
}

# A crate path through rmcp or tokio, or a bare or aliased import of either.
named='(^|[^A-Za-z0-9_:])(::)?(rmcp|tokio)( ?::| as |[^A-Za-z0-9_]*$)'
# `pub` not followed by `(`: visible outside the crate.
public='(^|[^A-Za-z0-9_])pub( [^(]|$)'

# One path per line, so a path with spaces is read whole. A listing that
# fails, or finds no source, is a failure: a check that read nothing must
# not pass.
files=$(find "$src" -name '*.rs' -print) ||
  { printf 'mcp private runtime: cannot run: cannot list %s\n' "$src" >&2; exit 2; }
[ -n "$files" ] ||
  { printf 'mcp private runtime: cannot run: no Rust source under %s\n' "$src" >&2; exit 2; }

# Sorted on its own, so a failing sort is seen: in a pipeline into the loop
# its status would be lost and the loop would read nothing and pass.
sorted=$(printf '%s\n' "$files" | LC_ALL=C sort) && [ -n "$sorted" ] ||
  { printf 'mcp private runtime: cannot run: cannot sort the source list\n' >&2; exit 2; }

while IFS= read -r file; do
  relative=${file#"$root"/}
  case "$file" in
    "$src"/wire/*) pattern=$public; why='is public in wire/' ;;
    *) pattern=$named; why='names rmcp or tokio outside wire/' ;;
  esac
  hits=$(awk -v pattern="$pattern" '
    { sub(/\/\/.*/, ""); source = source " " $0 }
    END {
      gsub(/[[:space:]]+/, " ", source)
      count = split(source, statements, /[;{}]/)
      for (part = 1; part <= count; ++part) {
        statement = statements[part]
        if (statement ~ pattern) {
          sub(/^ */, "", statement)
          print substr(statement, 1, 160)
        }
      }
    }
  ' "$file") ||
    { printf 'mcp private runtime: cannot run: cannot read or scan %s\n' "$relative" >&2; exit 2; }
  [ -n "$hits" ] || continue
  printf '%s\n' "$hits" | while IFS= read -r statement; do
    printf 'mcp private runtime: FAIL: %s %s: %s\n' "$relative" "$why" "$statement" >&2
  done
  status=1
done <<EOF
$sorted
EOF
[ "$status" -eq 0 ] || fail "keep rmcp and tokio inside crates/cw-mcp/src/wire/, and nothing there plain pub"

exit "$status"
