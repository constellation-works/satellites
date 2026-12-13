#!/usr/bin/env bash
# Exercise destructive cleanup only in disposable repositories.
set -euo pipefail
script=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)/cleanup-branches.sh
fixture=$(mktemp -d "${TMPDIR:-/tmp}/cleanup-branches-test.XXXXXX")
trap 'rm -rf "$fixture"' EXIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export TMPDIR="$fixture"

for case_name in mixed reversed; do
    repo="$fixture/$case_name"
    git init -q "$repo"
    git -C "$repo" -c core.hooksPath=/dev/null config core.hooksPath /dev/null
    printf 'base\n' >"$repo/a"
    git -C "$repo" add a
    git -C "$repo" commit -qm base
    git -C "$repo" worktree add -qb candidate "$fixture/$case_name-wt"
    wt="$fixture/$case_name-wt"
    printf 'index-only\n' >"$wt/a"
    git -C "$wt" add a
    if [[ "$case_name" == mixed ]]; then
        printf 'disk-only\n' >"$wt/a"
        expected=disk-only
    else
        printf 'base\n' >"$wt/a"
        printf 'untracked\n' >"$wt/untracked"
        expected=base
    fi
    rc=0
    (cd "$repo" && "$script" --confirm) >"$fixture/$case_name.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    grep -q 'staged changes or index check failure; keeping worktree' "$fixture/$case_name.log"
    [[ -d "$wt" ]]
    [[ $(git -C "$wt" show :a) == index-only ]]
    [[ $(cat "$wt/a") == "$expected" ]]
    [[ $(git -C "$wt" status --porcelain -- a) == 'MM a' ]]
    if [[ "$case_name" == reversed ]]; then
        [[ $(cat "$wt/untracked") == untracked ]]
    fi
done

# Ignored user files must retain both clean and otherwise dirty worktrees.
for case_name in ignored-clean ignored-dirty; do
    repo="$fixture/$case_name"
    wt="$fixture/$case_name-wt"
    git init -q "$repo"
    git -C "$repo" config core.hooksPath /dev/null
    printf 'local-only\n' >"$repo/.gitignore"
    printf 'base\n' >"$repo/a"
    git -C "$repo" add .gitignore a
    git -C "$repo" commit -qm base
    git -C "$repo" worktree add -qb candidate "$wt"
    printf 'private-fixture-content\n' >"$wt/local-only"
    if [[ "$case_name" == ignored-dirty ]]; then
        printf 'changed\n' >"$wt/a"
    fi
    (cd "$repo" && "$script") >"$fixture/$case_name-dry.log" 2>&1
    grep -q 'IGNORED' "$fixture/$case_name-dry.log"
    rc=0
    (cd "$repo" && "$script" --confirm) >"$fixture/$case_name.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    grep -q 'ignored files present; keeping worktree' "$fixture/$case_name.log"
    [[ -d "$wt" && -f "$wt/local-only" ]]
    [[ $(cat "$wt/local-only") == private-fixture-content ]]
    git -C "$repo" show-ref --verify --quiet refs/heads/candidate
    if [[ "$case_name" == ignored-dirty ]]; then
        [[ $(cat "$wt/a") == changed ]]
    fi
    ! grep -q 'private-fixture-content' "$fixture/$case_name-dry.log" "$fixture/$case_name.log"
done

# Ordinary unstaged changes still produce a usable patch and allow removal.
repo="$fixture/unstaged"
git init -q "$repo"
git -C "$repo" config core.hooksPath /dev/null
printf 'base\n' >"$repo/a"
git -C "$repo" add a
git -C "$repo" commit -qm base
git -C "$repo" worktree add -qb candidate "$fixture/unstaged-wt"
printf 'changed\n' >"$fixture/unstaged-wt/a"
(cd "$repo" && "$script" --confirm) >"$fixture/unstaged.log" 2>&1
[[ ! -e "$fixture/unstaged-wt" ]]
patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$fixture/unstaged.log")
[[ -f "$patch" ]]
git -C "$repo" apply "$patch"
[[ $(cat "$repo/a") == changed ]]
echo 'cleanup-branches fixture tests passed'
