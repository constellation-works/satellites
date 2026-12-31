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
# Normalize to an absolute path so a relative root whose leading component
# looks like an awk assignment (repo=1) or an option (-repo) is never parsed
# as either by find or awk, and so relatives below strip cleanly. A root that
# cannot be entered cannot be scanned, so it is a cannot-run failure.
normalized=$(CDPATH= cd -- "$root" 2>/dev/null && pwd -P) ||
  { printf 'mcp private runtime: cannot run: no %s\n' "$root/crates/cw-mcp/src" >&2; exit 2; }
root=$normalized
src="$root/crates/cw-mcp/src"
[ -d "$src" ] || { printf 'mcp private runtime: cannot run: no %s\n' "$src" >&2; exit 2; }

status=0
fail() {
  printf 'mcp private runtime: FAIL: %s\n' "$1" >&2
  status=1
}

# A crate path through rmcp or tokio, or a bare or aliased import of either.
named='(^|[^A-Za-z0-9_:])(::)?(rmcp|tokio)( ?::| as |[^A-Za-z0-9_]*$)'
# A brace-grouped root import (`use { ... }` or `use ::{ ... }`) and a
# root-level member naming rmcp or tokio (bare, aliased, or prefixed with ::).
root_use_group='(^|[^A-Za-z0-9_])use ?(:: ?)?[{]'
root_use_member='^ ?(:: ?)?(rmcp|tokio)( ?::| as | ?,| ?[}]| ?$)'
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
    "$src"/wire/*)
      pattern=$public; group=''; member=''; split_re='[;{}]'
      why='is public in wire/' ;;
    *)
      pattern=$named; group=$root_use_group; member=$root_use_member; split_re=';'
      why='names rmcp or tokio outside wire/' ;;
  esac
  # The file reaches awk on stdin, never as an operand: an operand could be
  # parsed as a variable assignment or an option, and with no file operand
  # awk would otherwise consume the loop's heredoc as its input.
  hits=$(SCAN_PATTERN="$pattern" SCAN_GROUP="$group" SCAN_MEMBER="$member" \
    SCAN_SPLIT="$split_re" awk '
    # A member starts just after the opening brace or a comma in a root-level
    # group. Unprefixed nested groups such as {tokio} or ::{tokio} inside
    # use { ... } stay at root level; path-prefixed groups such as
    # std::{tokio, io} and anything nested inside them do not.
    function has_root_member(rest, depth, delimiter, prefix, is_root) {
      depth = 1
      is_root[1] = 1
      while (depth) {
        if (is_root[depth] && rest ~ ENVIRON["SCAN_MEMBER"])
          return 1
        if (!match(rest, /[{},]/))
          return 0
        prefix = substr(rest, 1, RSTART - 1)
        delimiter = substr(rest, RSTART, 1)
        rest = substr(rest, RSTART + 1)
        if (delimiter == "{") {
          is_root[depth + 1] = is_root[depth] && (prefix ~ /^ ?(:: ?)?$/)
          ++depth
        } else if (delimiter == "}") {
          --depth
        }
      }
      return 0
    }
    function has_group(statement, group) {
      if (!length(group)) return 0
      while (match(statement, group)) {
        statement = substr(statement, RSTART + RLENGTH)
        if (has_root_member(statement)) return 1
      }
      return 0
    }
    { sub(/\/\/.*/, ""); source = source " " $0 }
    END {
      gsub(/[[:space:]]+/, " ", source)
      count = split(source, statements, ENVIRON["SCAN_SPLIT"])
      for (part = 1; part <= count; ++part) {
        statement = statements[part]
        if (statement ~ ENVIRON["SCAN_PATTERN"] ||
            has_group(statement, ENVIRON["SCAN_GROUP"])) {
          sub(/^ */, "", statement)
          print substr(statement, 1, 160)
        }
      }
    }
  ' < "$file") ||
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
