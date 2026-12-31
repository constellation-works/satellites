#!/bin/sh
# Run the architecture checks against disposable Rust workspaces.
set -eu

scripts=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
scratch=$(mktemp -d "${TMPDIR:-/tmp}/architecture-checks.XXXXXX")
trap 'rm -r "$scratch"' EXIT
root="$scratch/repo with spaces"
mkdir -p "$root" "$scratch/bin"
export CARGO_HOME="$scratch/cargo-home" CARGO_NET_OFFLINE=true
printf '[workspace]\nresolver = "2"\nmembers = ["crates/*"]\n' >"$root/Cargo.toml"
for crate in cw-base cw-cli cw-app cw-mcp; do
    crate_dir="$root/crates/$crate"
    mkdir -p "$crate_dir/src"
    printf '[package]\nname = "%s"\nversion = "0.1.0"\n[lib]\npath = "src/lib.rs"\n' \
        "$crate" >"$crate_dir/Cargo.toml"
    : >"$crate_dir/src/lib.rs"
done

base="$root/crates/cw-base/src/lib.rs"
cli="$root/crates/cw-cli"
app="$root/crates/cw-app"
mcp="$root/crates/cw-mcp/src"
mkdir -p "$cli/src/terminal" "$app/src/confirmation" "$mcp/wire"
printf 'use std::{io, path}; // std::fs\n' >"$base"
printf 'use std::io::IsTerminal;\n' >"$cli/src/terminal/mod.rs"
printf 'let _ = std::io::stdin();\n' >"$app/src/confirmation/mod.rs"
printf '// use tokio as runtime;\nuse std::io;\n' >"$mcp/lib.rs"
printf '%s\n' 'use rmcp as sdk;' 'pub(crate) struct Service;' 'pub(super) fn build() {}' \
    >"$mcp/wire/mod.rs"

failures=0
check() {
    label=$1 checker=$2 expected=$3 needle=$4
    shift 4
    actual=0
    "$@" sh "$scripts/check-$checker.sh" "$root" >"$scratch/output" 2>&1 || actual=$?
    if [ "$actual" -ne "$expected" ] ||
        { [ -n "$needle" ] && ! grep -Fq -- "$needle" "$scratch/output"; }; then
        printf '%s: expected status %s and diagnostic %s, got %s\n' \
            "$label" "$expected" "$needle" "$actual" >&2
        cat "$scratch/output" >&2
        failures=$((failures + 1))
    fi
}

check 'allowed imports and absent optional examples' dependency-direction 0 ''
check 'allowed wire visibility and comments' mcp-private-runtime 0 ''
for module in fs env process; do
    for members in "$module, io, path" "io, $module, path" "io, path, $module"; do
        printf 'use std::{\n    %s,\n};\n' "$members" >"$base"
        check "$members" dependency-direction 1 "cw-base names std::$module"
    done
done
printf 'use std::{os::unix::{self, fs}, path};\n' >"$base"
check 'unrelated nested member' dependency-direction 0 ''
printf 'use std::{io::{self, Read}, fs};\n' >"$base"
check 'forbidden member after nested group' dependency-direction 1 'cw-base names std::fs'
: >"$base"

mkdir "$cli/examples"
printf 'fn main() { std::io::stdout().is_terminal(); }\n' >"$cli/examples/probe.rs"
check 'terminal probe in example' dependency-direction 1 'examples/probe.rs'
: >"$cli/examples/probe.rs"
printf 'let _ = std::io::stdin();\n' >"$app/src/lib.rs"
check 'stdin outside confirmation' dependency-direction 1 'outside src/confirmation/'
: >"$app/src/lib.rs"

for declaration in \
    'pub use tokio;' \
    'pub use tokio as runtime;' \
    'use rmcp as sdk;' \
    'pub use {tokio, std::io};' \
    'use {rmcp, std::io};' \
    'pub use {std::io, tokio, std::fmt};' \
    'pub use {rmcp as sdk, std::io};' \
    'pub use {std::io, tokio as rt, std::fmt};' \
    'pub use {::tokio, std::io};' \
    'pub use ::{rmcp, std::io};' \
    'pub use{tokio, std::io};' \
    'pub use {std::{io, fmt}, tokio, core::mem};'; do
    printf '%s\n' "$declaration" >"$mcp/lib.rs"
    check "$declaration" mcp-private-runtime 1 'names rmcp or tokio outside wire/'
done
printf 'pub use {\n    tokio,\n    std::io,\n};\n' >"$mcp/lib.rs"
check 'multiline brace-grouped tokio import' mcp-private-runtime 1 'names rmcp or tokio outside wire/'
for declaration in \
    'pub use {std::io, core::fmt};' \
    'use {foo::tokio, std::io};' \
    'use foo::{tokio, bar};' \
    'pub use {std::{tokio, io}, core::fmt};' \
    'pub use {tokio_util::codec, std::io};' \
    '// pub use {tokio, std::io};'; do
    printf '%s\n' "$declaration" >"$mcp/lib.rs"
    check "$declaration" mcp-private-runtime 0 ''
done
: >"$mcp/lib.rs"
printf 'pub struct Service;\n' >"$mcp/wire/mod.rs"
check 'public wire item' mcp-private-runtime 1 'is public in wire/'
: >"$mcp/wire/mod.rs"

# Inject producer failures without relying on the current user's permissions.
for tool in find sort; do
    printf '#!/bin/sh\nexit 7\n' >"$scratch/bin/$tool"
    chmod +x "$scratch/bin/$tool"
    case "$tool" in find) diagnostic=list ;; sort) diagnostic=sort ;; esac
    check "failed $tool" dependency-direction 2 "cannot $diagnostic" env PATH="$scratch/bin:$PATH"
    check "failed $tool" mcp-private-runtime 2 "cannot $diagnostic" env PATH="$scratch/bin:$PATH"
    mv "$scratch/bin/$tool" "$scratch/$tool"
done
for file in "$base" "$cli/examples/probe.rs" "$mcp/lib.rs"; do
    mv "$file" "$scratch/source.rs"
    ln -s "$scratch/missing.rs" "$file"
    case "$file" in
        "$mcp"/*) checker=mcp-private-runtime ;;
        *) checker=dependency-direction ;;
    esac
    check "unreadable $file" "$checker" 2 "cannot read"
    mv -f "$scratch/source.rs" "$file"
done
mv "$cli/src" "$scratch/cli-src"
check 'missing required source' dependency-direction 2 'cannot list'

[ "$failures" -eq 0 ] || exit 1
printf 'architecture checks: ok\n'
