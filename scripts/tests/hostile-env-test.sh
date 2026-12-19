#!/usr/bin/env bash
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
runner="$repo_root/scripts/hostile-env-test.sh"

if [[ "$(uname -s)" != Linux ]]; then
    echo "hostile-env-test regression: requires Linux; skipped"
    exit 0
fi

test_parent="$(mktemp -d "${TMPDIR:-/tmp}/hostile-env-test.XXXXXX")"
cleanup() {
    local status=$?
    trap - EXIT
    if ! rmdir "$test_parent"; then
        echo "hostile-env-test regression: left temporary parent for inspection: $test_parent" >&2
        if [[ "$status" -eq 0 ]]; then
            status=1
        fi
    fi
    exit "$status"
}
trap cleanup EXIT

chmod 2700 "$test_parent"
parent_mode="$(stat -c %a "$test_parent")"
if [[ "$parent_mode" != 2700 ]]; then
    echo "hostile-env-test regression: expected setgid parent mode 2700, got $parent_mode" >&2
    exit 1
fi

output="$(
    umask 0002
    TMPDIR="$test_parent" "$runner" bash -c '
        set -euo pipefail
        mode="$(stat -c %a "$TMPDIR")"
        [[ "$mode" == 700 ]] || {
            echo "expected TMPDIR mode 700, got $mode" >&2
            exit 1
        }
        child_umask="$(umask)"
        [[ "$child_umask" == 0002 ]] || {
            echo "expected child umask 0002, got $child_umask" >&2
            exit 1
        }
        case "$TMPDIR" in
            *"tmp dir é") ;;
            *) echo "TMPDIR lost its awkward name: $TMPDIR" >&2; exit 1 ;;
        esac
        [[ "$HOME" == */home ]]
        grep -Fq "hostile-env: a test sourced the home profile" "$HOME/.profile"
        [[ -f "$HOME/.config/DECOY" ]]
        [[ -f "$XDG_DATA_HOME/DECOY" ]]
        printf "child: TMPDIR=%s mode=%s umask=%s decoys=verified\n" "$TMPDIR" "$mode" "$child_umask"
    '
)"

if ! grep -Fq ' mode=700 umask=0002 decoys=verified' <<<"$output"; then
    echo "hostile-env-test regression: child did not report the verified environment" >&2
    exit 1
fi
if ! grep -Fq 'hostile-env: the suite passed; no decoy git hook ran, the home is unchanged and TMPDIR is empty' <<<"$output"; then
    echo "hostile-env-test regression: runner did not report its isolation checks passing" >&2
    exit 1
fi

umask_output="$(
    umask 0022
    TMPDIR="$test_parent" "$runner" bash -c '
        set -euo pipefail
        child_umask="$(umask)"
        [[ "$child_umask" == 0002 ]] || {
            echo "expected child umask 0002 under caller 0022, got $child_umask" >&2
            exit 1
        }
        printf "child: umask=%s\n" "$child_umask"
    '
)"
if ! grep -Fq 'child: umask=0002' <<<"$umask_output"; then
    echo "hostile-env-test regression: runner did not enforce umask 0002 under caller 0022" >&2
    exit 1
fi

leftover="$(find "$test_parent" -mindepth 1 -maxdepth 1 -print)"
if [[ -n "$leftover" ]]; then
    echo "hostile-env-test regression: runner left entries in its caller's TMPDIR:" >&2
    printf '%s\n' "$leftover" >&2
    exit 1
fi

echo "hostile-env-test regression: setgid parent, 0700 TMPDIR, umask 0002, decoys and cleanup verified"
