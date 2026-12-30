#!/usr/bin/env bash
# Exercise destructive cleanup only in disposable repositories.
set -euo pipefail

script=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)/cleanup-branches.sh
fixture=$(mktemp -d "${TMPDIR:-/tmp}/cleanup-branches-test.XXXXXX")
# Resolve symlinks (macOS TMPDIR lives under /var, a link to /private/var): git reports
# worktree paths resolved, so the fixture paths the assertions compare must be canonical.
fixture=$(cd "$fixture" && pwd -P)
trap 'rm -rf "$fixture"' EXIT

# Hermetic test environment (STD-03 R20).
# Drop all inherited Git authority, including injected config and templates.
while IFS= read -r key; do
    case "$key" in GIT_*) unset "$key" ;; esac
done < <(compgen -e)
export HOME="$fixture/home"
export XDG_CONFIG_HOME="$fixture/xdg"
mkdir -p "$HOME" "$XDG_CONFIG_HOME"
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
export GIT_AUTHOR_NAME=test GIT_AUTHOR_EMAIL=test@example.invalid
export GIT_COMMITTER_NAME=test GIT_COMMITTER_EMAIL=test@example.invalid
export TMPDIR="$fixture"

# Inspect command selection only. Never invoke cleanup in the source checkout.
makefile=$(dirname "$script")/../Makefile
dry_command() {
    env -i PATH="$PATH" HOME="$HOME" "$@" make -n -f "$makefile" cleanup-branches
}
plain=$(dry_command)
[[ "$plain" == ./scripts/cleanup-branches.sh* && "$plain" != *--confirm* ]]
[[ $(dry_command CONFIRM=1) == "$plain" ]]
[[ $(dry_command MAKEFLAGS=CONFIRM=1) == "$plain" ]]
[[ $(dry_command MAKEFLAGS='-- CONFIRM=1') == "$plain" ]]
explicit=$(env -i PATH="$PATH" HOME="$HOME" make -n -f "$makefile" cleanup-branches-confirm)
[[ "$explicit" == "./scripts/cleanup-branches.sh --confirm"* ]]

assert_no_success() {
    local rc=0
    grep -F 'Wrote cleanup plan' "$1" >/dev/null || rc=$?
    if [[ "$rc" -ne 1 ]]; then
        echo "cleanup fixture: unexpected success or unreadable log $1 (grep $rc)" >&2
        return 1
    fi
}

assert_removed() {
    local rc=0
    git -C "$repo" show-ref --verify --quiet "refs/heads/$1" || rc=$?
    [[ "$rc" -eq 1 ]]
}

assert_private() {
    local rc=0
    grep -F 'private-fixture-content' "$@" >/dev/null || rc=$?
    if [[ "$rc" -ne 1 ]]; then
        echo "cleanup fixture: disclosure or unreadable log (grep $rc)" >&2
        exit 1
    fi
}

assert_preview_kept() {
    local path=$1 reason=$2 log=$3
    awk -v path="$path" -v reason="$reason" '
        /^Worktrees to remove:$/ { section = "remove"; next }
        /^Worktrees kept:$/ { section = "keep"; next }
        /^Branches to remove:$/ { section = ""; next }
        index($0, "  " path "  ") == 1 {
            if (section == "remove") removable = 1
            if (section == "keep" && index($0, "[" reason "]")) kept = 1
        }
        END { exit !(kept && !removable) }
    ' "$log"
}

assert_file_keep() {
    local wt=$1 reason=$2 log=$3
    local plan="$log.plan"
    (cd "$repo" && "$script") >"$log-dry.log" 2>&1
    assert_preview_kept "$wt" "$reason" "$log-dry.log"
    (cd "$repo" && "$script" --write-plan "$plan") >"$log-write.log" 2>&1
    assert_preview_kept "$wt" "$reason" "$log-write.log"
    (cd "$repo" && "$script" --plan "$plan") >"$log-validate.log" 2>&1
    grep -Fq "  $wt  [$reason]" "$log-validate.log"
    local mode rc
    local -a apply_opts
    for mode in fresh pinned; do
        apply_opts=(--confirm)
        if [[ "$mode" == pinned ]]; then apply_opts+=(--plan "$plan"); fi
        rc=0
        (cd "$repo" && "$script" "${apply_opts[@]}") >"$log-$mode.log" 2>&1 || rc=$?
        [[ "$rc" -ne 0 ]]
        grep -Fq "keeping worktree ($reason): $wt" "$log-$mode.log"
    done
}

init_repo() {
    local repo=$1
    local default_branch=${2:-main}
    git init -q "$repo"
    git -C "$repo" checkout -q -b "$default_branch"
    git -C "$repo" -c core.hooksPath=/dev/null config core.hooksPath /dev/null
    printf 'base\n' >"$repo/a"
    git -C "$repo" add a
    git -C "$repo" commit -qm base
}

# 1. Staged changes on owned worktrees (ORB-36588): kept with index/disk intact.
for case_name in mixed reversed; do
    repo="$fixture/$case_name"
    wt="$fixture/$case_name-wt"
    init_repo "$repo" main
    git -C "$repo" worktree add -qb candidate "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
    printf 'index-only\n' >"$wt/a"
    git -C "$wt" add a
    (cd "$repo" && "$script") >"$fixture/$case_name-dry.log" 2>&1
    grep -q 'STAGED' "$fixture/$case_name-dry.log"
    if [[ "$case_name" == mixed ]]; then
        printf 'disk-only\n' >"$wt/a"
        expected=disk-only
    else
        printf 'base\n' >"$wt/a"
        printf 'untracked\n' >"$wt/untracked"
        expected=base
    fi
    assert_file_keep "$wt" 'STAGED: staged changes or index check failure' "$fixture/$case_name"
    [[ -d "$wt" ]]
    [[ $(git -C "$wt" show :a) == index-only ]]
    [[ $(cat "$wt/a") == "$expected" ]]
    [[ $(git -C "$wt" status --porcelain -- a) == 'MM a' ]]
    git -C "$repo" show-ref --verify --quiet refs/heads/candidate
    if [[ "$case_name" == reversed ]]; then
        [[ $(cat "$wt/untracked") == untracked ]]
    fi
done

# 2. Ignored user files on owned worktrees (ORB-36589): kept without leaking paths/contents.
for case_name in ignored-clean ignored-dirty; do
    repo="$fixture/$case_name"
    wt="$fixture/$case_name-wt"
    init_repo "$repo" main
    printf 'local-only\n' >"$repo/.gitignore"
    git -C "$repo" add .gitignore
    git -C "$repo" commit -qm ignore
    git -C "$repo" worktree add -qb candidate "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
    printf 'private-fixture-content\n' >"$wt/local-only"
    if [[ "$case_name" == ignored-dirty ]]; then
        printf 'changed\n' >"$wt/a"
    fi
    assert_file_keep "$wt" 'IGNORED: ignored files present' "$fixture/$case_name"
    [[ -d "$wt" && -f "$wt/local-only" ]]
    [[ $(cat "$wt/local-only") == private-fixture-content ]]
    git -C "$repo" show-ref --verify --quiet refs/heads/candidate
    if [[ "$case_name" == ignored-dirty ]]; then
        [[ $(cat "$wt/a") == changed ]]
    fi
    assert_private "$fixture/$case_name-"*.log "$fixture/$case_name.plan"
done

# 3. Ordinary unstaged changes on owned worktrees still save a usable patch, allow removal,
#    and clear branch owner metadata so a recreated manual branch starts unowned.
repo="$fixture/unstaged"
wt="$fixture/unstaged-wt"
init_repo "$repo" main
git -C "$repo" worktree add -qb candidate "$wt"
(cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
printf 'changed\n' >"$wt/a"
(cd "$repo" && "$script" --confirm) >"$fixture/unstaged.log" 2>&1
[[ ! -e "$wt" ]]
assert_removed candidate
patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$fixture/unstaged.log")
[[ -f "$patch" ]]
git -C "$repo" apply "$patch"
[[ $(cat "$repo/a") == changed ]]
git -C "$repo" checkout -- a
git -C "$repo" branch candidate
(cd "$repo" && "$script" --confirm) >"$fixture/unstaged-recreated.log" 2>&1
git -C "$repo" show-ref --verify --quiet refs/heads/candidate
grep -q 'Keeping branch (UNOWNED): candidate' "$fixture/unstaged-recreated.log"

# A pinned plan binds file contents as well as the dirty/clean disposition.
# Rewrite existing edits to the same size so porcelain alone cannot detect it.
repo="$fixture/pinned-files"
init_repo "$repo"
printf 'local-only\n' >"$repo/.gitignore"
git -C "$repo" add .gitignore
git -C "$repo" commit -qm ignore
for kind in tracked-new tracked-edit untracked-new untracked-edit ignored-new staged-new unchanged; do
    wt="$fixture/pinned-$kind"
    git -C "$repo" worktree add -qb "$kind" "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch "$kind") >/dev/null
done
printf 'old\n' >"$fixture/pinned-tracked-edit/a"
printf 'old\n' >"$fixture/pinned-untracked-edit/new"
printf 'recover this\n' >"$fixture/pinned-unchanged/a"
recover_file=$'binary\tfile'
printf '\000binary\377\n' >"$fixture/pinned-unchanged/$recover_file"
cp "$fixture/pinned-unchanged/$recover_file" "$fixture/recover-expected"
recover_target=$'symlink target with trailing newline\n'
ln -s "$recover_target" "$fixture/pinned-unchanged/link"
pinned_plan="$fixture/pinned-files.plan"
(cd "$repo" && "$script" --write-plan "$pinned_plan") >"$fixture/pinned-write.log" 2>&1
(cd "$repo" && "$script" --plan "$pinned_plan") >/dev/null

# An old plan (no file fingerprint) cannot authorize either mode.
legacy_plan="$fixture/pinned-legacy.plan"
awk 'NR == 1 { $0 = "cleanup-branches-plan-v1" } $1 == "wt" { NF-- } { print }' "$pinned_plan" >"$legacy_plan"
for mode in validate apply; do
    plan_opts=(--plan "$legacy_plan")
    if [[ "$mode" == apply ]]; then plan_opts+=(--confirm); fi
    rc=0
    (cd "$repo" && "$script" "${plan_opts[@]}") >"$fixture/legacy-$mode.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    grep -q 'plan has no file fingerprints' "$fixture/legacy-$mode.log"
    [[ -d "$fixture/pinned-unchanged" ]]
done

printf 'new\n' >"$fixture/pinned-tracked-new/a"
printf 'new\n' >"$fixture/pinned-tracked-edit/a"
printf 'new\n' >"$fixture/pinned-untracked-new/new"
printf 'new\n' >"$fixture/pinned-untracked-edit/new"
printf 'private-fixture-content\n' >"$fixture/pinned-ignored-new/local-only"
printf 'new\n' >"$fixture/pinned-staged-new/a"
git -C "$fixture/pinned-staged-new" add a
rc=0
(cd "$repo" && "$script" --plan "$pinned_plan") >"$fixture/pinned-validate.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -Fq "  $fixture/pinned-unchanged  [FRESH]" "$fixture/pinned-validate.log"
rc=0
(cd "$repo" && "$script" --confirm --plan "$pinned_plan") >"$fixture/pinned-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
for kind in tracked-new tracked-edit untracked-new untracked-edit ignored-new staged-new; do
    wt="$fixture/pinned-$kind"
    grep -F "  $wt  [STALE:" "$fixture/pinned-validate.log" | grep -Fq 'file state changed'
    grep -F "keeping worktree: $wt" "$fixture/pinned-apply.log" | grep -Fq 'file state changed'
    [[ -d "$wt" ]]
    git -C "$repo" show-ref --verify --quiet "refs/heads/$kind"
    case "$kind" in
        tracked-*) [[ $(cat "$wt/a") == new ]] ;;
        untracked-*) [[ $(cat "$wt/new") == new ]] ;;
        ignored-new) [[ $(cat "$wt/local-only") == private-fixture-content ]] ;;
        staged-new) [[ $(git -C "$wt" show :a) == new ]] ;;
    esac
done
assert_private "$fixture/pinned-"*.log "$pinned_plan"
[[ ! -e "$fixture/pinned-unchanged" ]]
assert_removed unchanged
patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$fixture/pinned-apply.log")
[[ -f "$patch" ]]
git -C "$repo" apply "$patch"
[[ $(cat "$repo/a") == 'recover this' ]]
cmp -s "$fixture/recover-expected" "$repo/$recover_file"
readlink -n "$repo/link" | cmp - <(printf '%s' "$recover_target")

# Git's patch can stay identical while conversion hides an edit. Run both a
# lossy clean filter and LF normalization against empty and nonempty patches.
for conversion in filter eol; do
    repo="$fixture/conversion-$conversion"
    wt="$fixture/conversion-$conversion-wt"
    log="$fixture/conversion-$conversion"
    init_repo "$repo" main
    if [[ "$conversion" == filter ]]; then
        git -C "$repo" config --local filter.fixture.clean "sed '/^local-only /d'"
        printf 'a filter=fixture\n' >"$repo/.gitattributes"
        add_opts=(--detach "$wt")
        claim_opts=(--claim-worktree "$wt")
    else
        printf 'a text eol=lf\n' >"$repo/.gitattributes"
        add_opts=(-b candidate "$wt")
        claim_opts=(--claim-worktree "$wt" --claim-branch candidate)
    fi
    printf 'base private-fixture-content\n' >"$repo/a"
    git -C "$repo" add .gitattributes a
    git -C "$repo" commit -qm conversion
    git -C "$repo" worktree add -q "${add_opts[@]}"
    (cd "$repo" && "$script" "${claim_opts[@]}") >/dev/null
    head_before=$(git -C "$wt" rev-parse HEAD)
    objects_before=$(git -C "$repo" count-objects)
    reason='UNRECOVERABLE: cannot verify that recovery patch preserves worktree bytes and executable status'

    for visible in base changed; do
        plan="$log-$visible.plan"
        printf '%s private-fixture-content\n' "$visible" >"$wt/a"
        git -C "$wt" diff --binary HEAD >"$log-before.patch"
        (cd "$repo" && "$script" --write-plan "$plan" && "$script" --plan "$plan") >"$log-$visible-fresh.log" 2>&1
        grep -Fq "  $wt  [FRESH]" "$log-$visible-fresh.log"
        [[ $(git -C "$repo" count-objects) == "$objects_before" ]]

        if [[ "$conversion" == filter ]]; then
            printf 'local-only private-fixture-content\n' >>"$wt/a"
        else
            printf '%s private-fixture-content\r\n' "$visible" >"$wt/a"
        fi
        cp "$wt/a" "$log-expected"
        git -C "$wt" diff --binary HEAD >"$log-after.patch" 2>"$log-git.log"
        cmp "$log-before.patch" "$log-after.patch"

        for mode in validate apply; do
            plan_opts=(--plan "$plan")
            if [[ "$mode" == apply ]]; then plan_opts+=(--confirm); fi
            rc=0
            (cd "$repo" && "$script" "${plan_opts[@]}") >"$log-$visible-$mode.log" 2>&1 || rc=$?
            [[ "$rc" -ne 0 ]]
            grep -F "$wt" "$log-$visible-$mode.log" | grep -Fq "$reason"
            cmp "$log-expected" "$wt/a"
        done
        assert_file_keep "$wt" "$reason" "$log-$visible-kept"
        cmp "$log-expected" "$wt/a"
        [[ $(git -C "$wt" rev-parse HEAD) == "$head_before" ]]
        if [[ "$conversion" == eol ]]; then
            [[ $(git -C "$repo" rev-parse refs/heads/candidate) == "$head_before" ]]
            [[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
        fi
    done
    assert_private "$log-"*.log "$log-"*.plan

    # With the raw bytes represented by the patch again, the original dirty
    # plan can be applied, and the saved patch restores those exact bytes.
    printf 'changed private-fixture-content\n' >"$wt/a"
    cp "$wt/a" "$log-expected"
    (cd "$repo" && "$script" --confirm --plan "$log-changed.plan") >"$log-control.log" 2>&1
    [[ ! -e "$wt" ]]
    if [[ "$conversion" == eol ]]; then assert_removed candidate; fi
    patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$log-control.log")
    git -C "$repo" apply "$patch"
    cmp "$log-expected" "$repo/a"
done

# A mode-only edit can disappear from Git's patch in either direction.
for direction in add remove; do
    repo="$fixture/mode-$direction"
    wt="$repo-wt"
    log="$fixture/mode-$direction"
    init_repo "$repo" main
    if [[ "$direction" == remove ]]; then
        git -C "$repo" update-index --chmod=+x a
        git -C "$repo" commit -qm executable
    fi
    git -C "$repo" worktree add -qb candidate "$wt"
    git -C "$repo" config --local core.fileMode false
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
    plan="$log-before.plan"
    (cd "$repo" && "$script" --write-plan "$plan" && "$script" --plan "$plan") >"$log-before.log" 2>&1
    grep -Fq "  $wt  [FRESH]" "$log-before.log"
    if [[ "$direction" == add ]]; then
        [[ ! -x "$wt/a" ]]
        chmod +x "$wt/a"
    else
        [[ -x "$wt/a" ]]
        chmod -x "$wt/a"
    fi
    git -C "$wt" diff --quiet HEAD -- a
    reason='UNRECOVERABLE: cannot verify that recovery patch preserves worktree bytes and executable status'
    rc=0
    (cd "$repo" && "$script" --confirm --plan "$plan") >"$log-stale.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    grep -Fq "$reason" "$log-stale.log"
    assert_file_keep "$wt" "$reason" "$log-kept"
    [[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
    cmp "$wt/a" <(printf 'base\n')
    if [[ "$direction" == add ]]; then
        [[ -x "$wt/a" ]]
    else
        [[ ! -x "$wt/a" ]]
    fi
done

# Change each kind of protected state after capture, on the next worktree
# inventory. The shim runs synchronously so this does not depend on timing.
real_git=$(command -v git)
mkdir "$fixture/git-shim"
cat >"$fixture/git-shim/git" <<'EOF'
#!/usr/bin/env bash
if [[ ${1:-} == worktree && ${2:-} == list && ! -e "$RACE_MARKER" ]] &&
    compgen -G "$RACE_GITDIR/cleanup-branches-patches.*/*.patch" >/dev/null; then
    : >"$RACE_MARKER"
    case "$RACE_KIND" in
        gitlink) printf 'private-fixture-content\n' >"$RACE_WT/dep/local" ;;
        tracked) printf 'late edit\n' >"$RACE_WT/a" ;;
        ignored) printf 'private-fixture-content\n' >"$RACE_WT/local-only" ;;
        index) "$REAL_GIT" -C "$RACE_WT" add a ;;
        index-flags)
            "$REAL_GIT" -C "$RACE_WT" update-index --skip-worktree hidden || exit 1
            printf 'private-fixture-content\n' >"$RACE_WT/hidden"
            ;;
    esac
fi
exec "$REAL_GIT" "$@"
EOF
chmod +x "$fixture/git-shim/git"
for kind in tracked ignored index index-flags; do
    repo="$fixture/race-$kind"
    wt="$fixture/race-$kind-wt"
    init_repo "$repo"
    printf 'local-only\n' >"$repo/.gitignore"
    printf 'base\n' >"$repo/hidden"
    git -C "$repo" add .gitignore hidden
    git -C "$repo" commit -qm ignore
    git -C "$repo" worktree add -qb candidate "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
    printf 'captured edit\n' >"$wt/a"
    plan="$fixture/race-$kind.plan"
    (cd "$repo" && "$script" --write-plan "$plan") >/dev/null
    rc=0
    (cd "$repo" && PATH="$fixture/git-shim:$PATH" REAL_GIT="$real_git" \
        RACE_GITDIR="$repo/.git" RACE_WT="$wt" RACE_KIND="$kind" \
        RACE_MARKER="$fixture/race-$kind.marker" "$script" --confirm --plan "$plan") \
        >"$fixture/race-$kind.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 && -f "$fixture/race-$kind.marker" && -d "$wt" ]]
    git -C "$repo" show-ref --verify --quiet refs/heads/candidate
    case "$kind" in
        tracked) [[ $(cat "$wt/a") == 'late edit' ]] ;;
        ignored) [[ $(cat "$wt/local-only") == private-fixture-content ]]; assert_private "$fixture/race-$kind.log" ;;
        index) [[ $(git -C "$wt" show :a) == 'captured edit' ]] ;;
        index-flags)
            grep -Fq 'INDEX FLAGS:' "$fixture/race-$kind.log"
            cmp -s "$wt/hidden" <(printf 'private-fixture-content\n')
            assert_private "$fixture/race-$kind.log"
            ;;
    esac
done

# The reported patch survives even when TMPDIR names a directory inside the
# checkout being removed, directly or through an alias.
for mode in direct alias; do
    repo="$fixture/tmp-$mode"
    wt="$repo-wt"
    init_repo "$repo"
    git -C "$repo" worktree add -qb candidate "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
    printf 'recover me\n' >"$wt/a"
    mkdir "$wt/scratch"
    tmp="$wt/scratch"
    if [[ "$mode" == alias ]]; then
        ln -s "$tmp" "$fixture/link"
        tmp="$fixture/link"
    fi
    log="$fixture/tmp-$mode.log"
    (cd "$repo" && TMPDIR="$tmp" "$script" --confirm) >"$log" 2>&1
    [[ ! -e "$wt" ]]
    patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$log")
    [[ -s "$patch" ]]
    git -C "$repo" apply "$patch"
    [[ $(cat "$repo/a") == "recover me" ]]
done

# 4. Manually created (unowned) checkouts and branches with unique commits are kept and reported,
#    while positively owned targets in the same repository are still cleaned.
repo="$fixture/manual-unowned"
init_repo "$repo" main
manual_wt="$fixture/manual-wt"
git -C "$repo" worktree add -qb manual-feat "$manual_wt"
printf 'manual-work\n' >"$manual_wt/work"
git -C "$manual_wt" add work
git -C "$manual_wt" commit -qm "manual unique commit"
manual_sha=$(git -C "$manual_wt" rev-parse HEAD)

manual_detached="$fixture/manual-detached"
git -C "$repo" worktree add -q --detach "$manual_detached"
printf 'detached-manual\n' >"$manual_detached/d"
git -C "$manual_detached" add d
git -C "$manual_detached" commit -qm "manual detached commit"
manual_detached_sha=$(git -C "$manual_detached" rev-parse HEAD)

git -C "$repo" branch manual-only "$manual_sha"

owned_wt="$fixture/owned-clean-wt"
git -C "$repo" worktree add -qb owned-merged "$owned_wt"
(cd "$repo" && "$script" --claim-worktree "$owned_wt" --claim-branch owned-merged) >/dev/null

(cd "$repo" && "$script") >"$fixture/manual-dry.log" 2>&1
grep -q 'UNOWNED' "$fixture/manual-dry.log"
grep -q 'manual-feat' "$fixture/manual-dry.log"
grep -q 'owned-merged' "$fixture/manual-dry.log"

(cd "$repo" && "$script" --confirm) >"$fixture/manual-confirm.log" 2>&1
[[ ! -e "$owned_wt" ]]
assert_removed owned-merged
[[ -d "$manual_wt" ]]
[[ $(git -C "$manual_wt" rev-parse HEAD) == "$manual_sha" ]]
git -C "$repo" show-ref --verify --quiet refs/heads/manual-feat
[[ $(git -C "$repo" rev-parse refs/heads/manual-feat) == "$manual_sha" ]]
[[ -d "$manual_detached" ]]
[[ $(git -C "$manual_detached" rev-parse HEAD) == "$manual_detached_sha" ]]
[[ $(git -C "$repo" rev-parse refs/heads/manual-only) == "$manual_sha" ]]
grep -q 'Keeping worktree (UNOWNED):' "$fixture/manual-confirm.log"
grep -q 'Keeping branch (UNOWNED): manual-only' "$fixture/manual-confirm.log"

# 5. Missing worktree registrations (unowned and owned) are kept and reported, never pruned.
repo="$fixture/missing-reg"
init_repo "$repo" main
miss_unowned="$fixture/miss-unowned-wt"
miss_owned="$fixture/miss-owned-wt"
git -C "$repo" worktree add -qb miss-unowned-br "$miss_unowned"
git -C "$repo" worktree add -qb miss-owned-br "$miss_owned"
(cd "$repo" && "$script" --claim-worktree "$miss_owned" --claim-branch miss-owned-br) >/dev/null
rm -rf "$miss_unowned" "$miss_owned"

(cd "$repo" && "$script") >"$fixture/missing-dry.log" 2>&1
grep -q 'MISSING' "$fixture/missing-dry.log"

rc=0
(cd "$repo" && "$script" --confirm) >"$fixture/missing-confirm.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'keeping worktree (MISSING):' "$fixture/missing-confirm.log"
git -C "$repo" worktree list --porcelain >"$fixture/missing-after.txt"
grep -Fq "worktree $miss_unowned" "$fixture/missing-after.txt"
grep -Fq "worktree $miss_owned" "$fixture/missing-after.txt"
git -C "$repo" show-ref --verify --quiet refs/heads/miss-unowned-br
git -C "$repo" show-ref --verify --quiet refs/heads/miss-owned-br

# 6. Ambiguous targets (corrupt owner record, owned wt on unowned branch, duplicate branch owner,
#    renamed owned branch) are kept and reported, never removed.
repo="$fixture/ambiguous"
init_repo "$repo" main

# 6a. Corrupt worktree owner record
corrupt_wt="$fixture/corrupt-wt"
git -C "$repo" worktree add -qb corrupt-br "$corrupt_wt"
(cd "$repo" && "$script" --claim-worktree "$corrupt_wt" --claim-branch corrupt-br) >/dev/null
corrupt_gd=$(git -C "$corrupt_wt" rev-parse --git-dir)
printf 'extra=unexpected\n' >>"$corrupt_gd/cleanup-branches.owner"

# 6b. Owned worktree checked out on an unowned branch
mismatch_wt="$fixture/mismatch-wt"
git -C "$repo" worktree add -qb unowned-br "$mismatch_wt"
(cd "$repo" && "$script" --claim-worktree "$mismatch_wt") >/dev/null

# 6c. Duplicate branch owner entries
git -C "$repo" branch dup-owner-br
(cd "$repo" && "$script" --claim-branch dup-owner-br) >/dev/null
git -C "$repo" config --local --add branch.dup-owner-br.cleanupOwner other-owner

# 6d. Renamed owned branch (cleanupRef mismatch)
git -C "$repo" branch orig-owned-br
(cd "$repo" && "$script" --claim-branch orig-owned-br) >/dev/null
git -C "$repo" branch -m orig-owned-br renamed-owned-br

(cd "$repo" && "$script") >"$fixture/ambiguous-dry.log" 2>&1
grep -q 'AMBIGUOUS' "$fixture/ambiguous-dry.log"

rc=0
(cd "$repo" && "$script" --confirm) >"$fixture/ambiguous-confirm.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
[[ -d "$corrupt_wt" ]]
[[ -d "$mismatch_wt" ]]
git -C "$repo" show-ref --verify --quiet refs/heads/corrupt-br
git -C "$repo" show-ref --verify --quiet refs/heads/unowned-br
git -C "$repo" show-ref --verify --quiet refs/heads/dup-owner-br
git -C "$repo" show-ref --verify --quiet refs/heads/renamed-owned-br
grep -q 'AMBIGUOUS' "$fixture/ambiguous-confirm.log"

# 7. Preserve unique commits via verified recovery refs before deleting owned ref or detached checkout.
repo="$fixture/unique-recovery"
init_repo "$repo" main

uniq_wt="$fixture/uniq-wt"
git -C "$repo" worktree add -qb owned-unique-br "$uniq_wt"
printf 'unique-branch-commit\n' >"$uniq_wt/ub"
git -C "$uniq_wt" add ub
git -C "$uniq_wt" commit -qm "unique branch commit"
uniq_br_sha=$(git -C "$uniq_wt" rev-parse HEAD)
(cd "$repo" && "$script" --claim-worktree "$uniq_wt" --claim-branch owned-unique-br) >/dev/null

det_wt="$fixture/uniq-det-wt"
git -C "$repo" worktree add -q --detach "$det_wt"
printf 'unique-detached-commit\n' >"$det_wt/ud"
git -C "$det_wt" add ud
git -C "$det_wt" commit -qm "unique detached commit"
uniq_det_sha=$(git -C "$det_wt" rev-parse HEAD)
(cd "$repo" && "$script" --claim-worktree "$det_wt") >/dev/null

git -C "$repo" branch owned-merged-br main
(cd "$repo" && "$script" --claim-branch owned-merged-br) >/dev/null

(cd "$repo" && "$script" --confirm) >"$fixture/recovery.log" 2>&1
[[ ! -e "$uniq_wt" ]]
[[ ! -e "$det_wt" ]]
assert_removed owned-unique-br
assert_removed owned-merged-br

br_rec_ref=$(git -C "$repo" for-each-ref --format '%(refname)' 'refs/cleanup-recovery/*/heads/owned-unique-br')
[[ -n "$br_rec_ref" ]]
[[ $(git -C "$repo" rev-parse --verify "${br_rec_ref}^{commit}") == "$uniq_br_sha" ]]

det_rec_ref=$(git -C "$repo" for-each-ref --format '%(refname)' 'refs/cleanup-recovery/*/detached/*')
[[ -n "$det_rec_ref" ]]
[[ $(git -C "$repo" rev-parse --verify "${det_rec_ref}^{commit}") == "$uniq_det_sha" ]]

# Merged branch needs no recovery ref.
merged_rec_ref=$(git -C "$repo" for-each-ref --format '%(refname)' 'refs/cleanup-recovery/*/heads/owned-merged-br')
[[ -z "$merged_rec_ref" ]]

# 8. Moved branch after planning is kept at its new tip and reported as changed.
repo="$fixture/moved-branch"
init_repo "$repo" main
git -C "$repo" branch moving-br main
(cd "$repo" && "$script" --claim-branch moving-br) >/dev/null
moved_plan="$fixture/moved.plan"
(cd "$repo" && "$script" --write-plan "$moved_plan") >"$fixture/moved-write.log" 2>&1

# Advance moving-br to a brand-new commit after planning.
adv_wt="$fixture/adv-wt"
git -C "$repo" worktree add -q "$adv_wt" moving-br
printf 'new-tip\n' >"$adv_wt/tip"
git -C "$adv_wt" add tip
git -C "$adv_wt" commit -qm "advanced after plan"
new_tip_sha=$(git -C "$adv_wt" rev-parse HEAD)
git -C "$repo" worktree remove "$adv_wt"

rc=0
(cd "$repo" && "$script" --plan "$moved_plan") >"$fixture/moved-val.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'STALE: planned branch moved' "$fixture/moved-val.log"

rc=0
(cd "$repo" && "$script" --confirm --plan "$moved_plan") >"$fixture/moved-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'planned branch moved' "$fixture/moved-apply.log"
[[ $(git -C "$repo" rev-parse refs/heads/moving-br) == "$new_tip_sha" ]]

# 9. Newly protected checkout (switched to main or locked after planning) is kept and reported.
repo="$fixture/newly-protected"
init_repo "$repo" agent-main
git -C "$repo" branch main agent-main

switch_wt="$fixture/switch-wt"
git -C "$repo" worktree add -qb switch-br "$switch_wt"
(cd "$repo" && "$script" --claim-worktree "$switch_wt" --claim-branch switch-br) >/dev/null

lock_wt="$fixture/lock-wt"
git -C "$repo" worktree add -qb lock-br "$lock_wt"
(cd "$repo" && "$script" --claim-worktree "$lock_wt" --claim-branch lock-br) >/dev/null

prot_plan="$fixture/protected.plan"
(cd "$repo" && "$script" --write-plan "$prot_plan") >"$fixture/prot-write.log" 2>&1

# Mutate after planning: switch switch-wt to main and lock lock-wt.
git -C "$switch_wt" checkout -q main
git -C "$repo" worktree lock "$lock_wt"

rc=0
(cd "$repo" && "$script" --confirm --plan "$prot_plan") >"$fixture/prot-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
[[ -d "$switch_wt" ]]
[[ $(git -C "$switch_wt" symbolic-ref --short HEAD) == main ]]
grep -q 'newly protected' "$fixture/prot-apply.log"
[[ -d "$lock_wt" ]]
git -C "$repo" show-ref --verify --quiet refs/heads/lock-br

# 10. Stale plan cannot delete replacement state (same path/name/commit: unowned replacement,
#     newly owned replacement, replaced branch, and non-git replacement directory).
repo="$fixture/stale-replacement"
init_repo "$repo" main

rep_unowned_wt="$fixture/rep-unowned-wt"
git -C "$repo" worktree add -qb rep-unowned-br "$rep_unowned_wt"
(cd "$repo" && "$script" --claim-worktree "$rep_unowned_wt" --claim-branch rep-unowned-br) >/dev/null

rep_owned_wt="$fixture/rep-owned-wt"
git -C "$repo" worktree add -qb rep-owned-br "$rep_owned_wt"
(cd "$repo" && "$script" --claim-worktree "$rep_owned_wt" --claim-branch rep-owned-br) >/dev/null

rep_dir_wt="$fixture/rep-dir-wt"
git -C "$repo" worktree add -qb rep-dir-br "$rep_dir_wt"
(cd "$repo" && "$script" --claim-worktree "$rep_dir_wt" --claim-branch rep-dir-br) >/dev/null

git -C "$repo" branch rep-only-br main
(cd "$repo" && "$script" --claim-branch rep-only-br) >/dev/null

stale_plan="$fixture/stale.plan"
(cd "$repo" && "$script" --write-plan "$stale_plan") >"$fixture/stale-write.log" 2>&1

# Replace rep_unowned_wt with a brand-new manual worktree at the exact same path, branch, and commit.
git -C "$repo" worktree remove "$rep_unowned_wt"
git -C "$repo" branch -D rep-unowned-br >/dev/null
git -C "$repo" worktree add -qb rep-unowned-br "$rep_unowned_wt"
printf 'manual-replacement\n' >"$rep_unowned_wt/replacement.txt"

# Replace rep_owned_wt with a newly owned worktree at the exact same path, branch, and commit.
git -C "$repo" worktree remove "$rep_owned_wt"
git -C "$repo" branch -D rep-owned-br >/dev/null
git -C "$repo" worktree add -qb rep-owned-br "$rep_owned_wt"
printf 'owned-replacement\n' >"$rep_owned_wt/owned-replacement.txt"
(cd "$repo" && "$script" --claim-worktree "$rep_owned_wt" --claim-branch rep-owned-br) >/dev/null

# Replace rep_dir_wt with a plain non-git directory holding user data.
git -C "$repo" worktree remove "$rep_dir_wt"
mkdir -p "$rep_dir_wt"
printf 'precious-non-git-data\n' >"$rep_dir_wt/precious.txt"

# Delete and recreate rep-only-br manually at the exact same commit.
git -C "$repo" branch -D rep-only-br >/dev/null
git -C "$repo" branch rep-only-br main

rc=0
(cd "$repo" && "$script" --confirm --plan "$stale_plan") >"$fixture/stale-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
[[ -d "$rep_unowned_wt" && $(cat "$rep_unowned_wt/replacement.txt") == manual-replacement ]]
git -C "$repo" show-ref --verify --quiet refs/heads/rep-unowned-br
[[ -d "$rep_owned_wt" && $(cat "$rep_owned_wt/owned-replacement.txt") == owned-replacement ]]
git -C "$repo" show-ref --verify --quiet refs/heads/rep-owned-br
[[ -d "$rep_dir_wt" && $(cat "$rep_dir_wt/precious.txt") == precious-non-git-data ]]
git -C "$repo" show-ref --verify --quiet refs/heads/rep-only-br

# Truncated plan and cross-repository plan fail closed before deleting anything.
head -n 2 "$stale_plan" >"$fixture/truncated.plan"
rc=0
(cd "$repo" && "$script" --confirm --plan "$fixture/truncated.plan") >"$fixture/trunc.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'truncated or incomplete plan file' "$fixture/trunc.log"

other_repo="$fixture/other-repo"
init_repo "$other_repo" main
rc=0
(cd "$other_repo" && "$script" --confirm --plan "$stale_plan") >"$fixture/cross-repo.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'plan belongs to a different repository' "$fixture/cross-repo.log"

# 11. Additional adversarial freshness & path-safety cases:
#     - worktree path with spaces round-trips through --write-plan / --confirm --plan
#     - registered worktree path replaced on disk by a plain non-git directory without unregistering
#     - standalone planned branch checked out into a new worktree after planning
#     - planned detached worktree advanced to a new commit after planning
#     - planned worktree invoked from inside itself (newly protected invoking checkout)
repo="$fixture/adversarial"
init_repo "$repo" main

space_wt="$fixture/space wt"
git -C "$repo" worktree add -qb space-br "$space_wt"
(cd "$repo" && "$script" --claim-worktree "$space_wt" --claim-branch space-br) >/dev/null
space_plan="$fixture/space.plan"
(cd "$repo" && "$script" --write-plan "$space_plan") >/dev/null
(cd "$repo" && "$script" --confirm --plan "$space_plan") >/dev/null
[[ ! -e "$space_wt" ]]
assert_removed space-br

reg_rep_wt="$fixture/reg-rep-wt"
git -C "$repo" worktree add -qb reg-rep-br "$reg_rep_wt"
(cd "$repo" && "$script" --claim-worktree "$reg_rep_wt" --claim-branch reg-rep-br) >/dev/null

det_adv_wt="$fixture/det-adv-wt"
git -C "$repo" worktree add -q --detach "$det_adv_wt"
(cd "$repo" && "$script" --claim-worktree "$det_adv_wt") >/dev/null

git -C "$repo" branch checked-out-later main
(cd "$repo" && "$script" --claim-branch checked-out-later) >/dev/null

inv_wt="$fixture/invoking-later-wt"
git -C "$repo" worktree add -qb invoking-later-br "$inv_wt"
(cd "$repo" && "$script" --claim-worktree "$inv_wt" --claim-branch invoking-later-br) >/dev/null

adv_plan="$fixture/adv.plan"
(cd "$repo" && "$script" --write-plan "$adv_plan") >/dev/null

# Replace reg_rep_wt on disk with a plain directory without unregistering it.
rm -rf "$reg_rep_wt"
mkdir -p "$reg_rep_wt"
printf 'disk-replacement\n' >"$reg_rep_wt/keep.txt"

# Advance detached worktree HEAD after planning.
printf 'det-adv\n' >"$det_adv_wt/newfile"
git -C "$det_adv_wt" add newfile
git -C "$det_adv_wt" commit -qm "detached advanced after plan"
det_adv_new_sha=$(git -C "$det_adv_wt" rev-parse HEAD)

# Check out planned standalone branch into a new worktree after planning.
later_wt="$fixture/later-co-wt"
git -C "$repo" worktree add -q "$later_wt" checked-out-later

# Run --confirm --plan from INSIDE inv_wt so inv_wt is now the invoking checkout.
rc=0
(cd "$inv_wt" && "$script" --confirm --plan "$adv_plan") >"$fixture/adv-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
[[ -d "$reg_rep_wt" && $(cat "$reg_rep_wt/keep.txt") == disk-replacement ]]
git -C "$repo" show-ref --verify --quiet refs/heads/reg-rep-br
[[ -d "$det_adv_wt" && $(git -C "$det_adv_wt" rev-parse HEAD) == "$det_adv_new_sha" ]]
git -C "$repo" show-ref --verify --quiet refs/heads/checked-out-later
[[ -d "$inv_wt" ]]
git -C "$repo" show-ref --verify --quiet refs/heads/invoking-later-br
grep -q 'newly protected' "$fixture/adv-apply.log"

# A linked checkout can be claimed externally but cannot claim itself.
repo="$fixture/claim-checks"
init_repo "$repo"
wt="$fixture/claim-linked"
git -C "$repo" worktree add -qb linked "$wt"
owner_file="$(git -C "$wt" rev-parse --git-dir)/cleanup-branches.owner"
for state in absent existing; do
    rc=0
    (cd "$wt" && "$script" --claim-worktree .) >"$fixture/self.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    grep -q 'refusing to claim invoking worktree' "$fixture/self.log"
    if [[ "$state" == absent ]]; then
        [[ ! -e "$owner_file" ]]
        (cd "$repo" && "$script" --claim-worktree "$wt") >/dev/null
        cp "$owner_file" "$fixture/owner-before"
    else
        cmp "$owner_file" "$fixture/owner-before"
    fi
done

# Descendant refs do not establish the existence of their prefix.
repo="$fixture/exact-ref"
init_repo "$repo"
git -C "$repo" branch feature/child
rc=0
(cd "$repo" && "$script" --claim-branch feature) >"$fixture/prefix.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'branch does not exist' "$fixture/prefix.log"
rc=0
git -C "$repo" config --local --get-regexp '^branch\.feature\.cleanup' >/dev/null || rc=$?
[[ "$rc" -eq 1 ]]
git -C "$repo" branch -d feature/child >/dev/null
git -C "$repo" branch feature
(cd "$repo" && "$script" --confirm) >"$fixture/prefix-confirm.log"
git -C "$repo" show-ref --verify --quiet refs/heads/feature
grep -q 'Keeping branch (UNOWNED): feature' "$fixture/prefix-confirm.log"

# Preserve the old metadata and commit to isolate the verifier's refname check.
(cd "$repo" && "$script" --claim-branch feature) >/dev/null
plan="$fixture/prefix.plan"
(cd "$repo" && "$script" --write-plan "$plan") >/dev/null
git -C "$repo" update-ref -d refs/heads/feature HEAD
git -C "$repo" branch feature/child
rc=0
(cd "$repo" && "$script" --plan "$plan") >"$fixture/prefix-validate.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'planned branch no longer exists' "$fixture/prefix-validate.log"

# A config failure preserves the ref and consumes its ownership. Recreate
# with plumbing so the stale config is deliberately left in place.
repo="$fixture/config-locked"
init_repo "$repo"
git -C "$repo" branch renew
(cd "$repo" && "$script" --claim-branch renew) >/dev/null
touch "$repo/.git/config.lock"
rc=0
(cd "$repo" && "$script" --confirm) >"$fixture/locked.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 && -f "$repo/.git/config.lock" ]]
grep -q 'failed to clear ownership; keeping branch: renew' "$fixture/locked.log"
git -C "$repo" show-ref --verify --quiet refs/heads/renew
rm "$repo/.git/config.lock"
git -C "$repo" update-ref -d refs/heads/renew HEAD
git -C "$repo" branch renew
(cd "$repo" && "$script" --confirm) >"$fixture/renew.log"
git -C "$repo" show-ref --verify --quiet refs/heads/renew
grep -q 'Keeping branch (UNOWNED): renew' "$fixture/renew.log"
(cd "$repo" && "$script" --claim-branch renew && "$script" --confirm) >/dev/null
assert_removed renew

# Exercise repeated octal rows in both the saved and internal plans.
repo="$fixture/repeated"
init_repo "$repo"
wt="$fixture/$(printf '%080d' 0)"
for mode in explicit direct; do
    git -C "$repo" worktree add -qb repeated "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch repeated) >/dev/null
    if [[ "$mode" == explicit ]]; then
        plan="$fixture/repeated.plan"
        (cd "$repo" && "$script" --write-plan "$plan" && "$script" --plan "$plan") >/dev/null
        # Reject extra bytes before the first removal, preserving the input.
        for suffix in 'notes without newline' 'notes\n' '\000'; do
            bad="$fixture/trailing.plan"
            cp "$plan" "$bad"
            printf '%b' "$suffix" >>"$bad"
            cp "$bad" "$bad.orig"
            for action in validate apply write; do
                case "$action" in
                    validate) args=(--plan "$bad") ;;
                    apply) args=(--confirm --plan "$bad") ;;
                    write) args=(--write-plan "$bad") ;;
                esac
                rc=0
                (cd "$repo" && "$script" "${args[@]}") >"$bad.log" 2>&1 || rc=$?
                [[ "$rc" -ne 0 && -d "$wt" ]]
                git -C "$repo" show-ref --verify --quiet refs/heads/repeated
                assert_no_success "$bad.log"
                cmp "$bad" "$bad.orig"
            done
        done
        (cd "$repo" && "$script" --confirm --plan "$plan") >/dev/null
    else
        (cd "$repo" && "$script" --confirm) >/dev/null
    fi
    [[ ! -e "$wt" ]]
    assert_removed repeated
done

# 11b. --write-plan never replaces existing data (STD-03 R29): an unrelated file,
#      a directory and a symlink are refused untouched; a new file validates; an
#      earlier plan is also kept; use a fresh path for a new plan.
wp_repo="$fixture/write-plan-guard"
init_repo "$wp_repo" main
wp_file="$fixture/unrelated.txt"
printf 'precious-data\n' >"$wp_file"
rc=0
(cd "$wp_repo" && "$script" --write-plan "$wp_file") >"$fixture/wp-file.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 && $(cat "$wp_file") == precious-data ]]
assert_no_success "$fixture/wp-file.log"

wp_dir="$fixture/wp-dir"
mkdir "$wp_dir"
printf 'keep\n' >"$wp_dir/existing"
rc=0
(cd "$wp_repo" && "$script" --write-plan "$wp_dir") >"$fixture/wp-dir.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 && $(ls -A "$wp_dir") == existing ]]
assert_no_success "$fixture/wp-dir.log"

wp_link="$fixture/wp-link"
ln -s "$wp_file" "$wp_link"
rc=0
(cd "$wp_repo" && "$script" --write-plan "$wp_link") >"$fixture/wp-link.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 && -L "$wp_link" && $(cat "$wp_file") == precious-data ]]
assert_no_success "$fixture/wp-link.log"

# A matching header is not ownership: malformed, truncated and unrelated data that
# begin with the plan header are preserved byte-for-byte (ORB-36760).
wp_valid="$fixture/wp-valid.plan"
(cd "$wp_repo" && "$script" --write-plan "$wp_valid") >/dev/null
wp_case=0
for wp_content in \
    $'cleanup-branches-plan-v2\nprecious notes\n' \
    $'cleanup-branches-plan-v2\n' \
    $'cleanup-branches-plan-v2' \
    $'cleanup-branches-plan-v2\nrepo_common_dir_hash=deadbeef\nend\n' \
    $'cleanup-branches-plan-v2\nrepo_common_dir_hash=deadbeef\nprecious notes\n' \
    "$(sed '$d' "$wp_valid")" \
    "$(cat "$wp_valid")"$'\nprecious notes\n'; do
    wp_case=$((wp_case + 1))
    wp_hdr="$fixture/wp-hdr-$wp_case"
    printf '%s' "$wp_content" >"$wp_hdr"
    cp "$wp_hdr" "$wp_hdr.orig"
    rc=0
    (cd "$wp_repo" && "$script" --write-plan "$wp_hdr") >"$wp_hdr.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    cmp -s "$wp_hdr" "$wp_hdr.orig"
    assert_no_success "$wp_hdr.log"
done
# A complete plan for a different repository is not this repository's to replace.
wp_other_repo="$fixture/write-plan-other"
init_repo "$wp_other_repo" main
wp_other="$fixture/wp-other.plan"
(cd "$wp_other_repo" && "$script" --write-plan "$wp_other") >/dev/null
cp "$wp_other" "$wp_other.orig"
rc=0
(cd "$wp_repo" && "$script" --write-plan "$wp_other") >"$fixture/wp-other.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
cmp -s "$wp_other" "$wp_other.orig"
assert_no_success "$fixture/wp-other.log"

wp_new="$fixture/wp-new.plan"
(cd "$wp_repo" && "$script" --write-plan "$wp_new") >"$fixture/wp-new.log" 2>&1
grep -q 'Wrote cleanup plan' "$fixture/wp-new.log"
(cd "$wp_repo" && "$script" --plan "$wp_new") >/dev/null
cp "$wp_new" "$wp_new.orig"
rc=0
(cd "$wp_repo" && "$script" --write-plan "$wp_new") >"$fixture/wp-existing.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
assert_no_success "$fixture/wp-existing.log"
cmp -s "$wp_new" "$wp_new.orig"
(cd "$wp_repo" && "$script" --plan "$wp_new") >/dev/null

# At the publication boundary, a competitor appears after the initial check.
# The shim either fails outright or lets link(2) reject the occupied path.
real_perl=$(command -v perl)
mkdir "$fixture/perl-shim"
cat >"$fixture/perl-shim/perl" <<'EOF'
#!/usr/bin/env bash
[[ ! -e "$RACE_DEST" && ! -L "$RACE_DEST" ]] || exit 99
[[ -s "$3" ]] || exit 98
printf 'competing data\n' >"$RACE_DEST"
if [[ "$RACE_MODE" == fail ]]; then exit 1; fi
exec "$REAL_PERL" "$@"
EOF
chmod +x "$fixture/perl-shim/perl"
for mode in fail link; do
    race_dest="$fixture/wp-race-$mode.plan"
    rc=0
    (cd "$wp_repo" && PATH="$fixture/perl-shim:$PATH" REAL_PERL="$real_perl" \
        RACE_DEST="$race_dest" RACE_MODE="$mode" "$script" --write-plan "$race_dest") \
        >"$fixture/wp-race-$mode.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 && $(cat "$race_dest") == 'competing data' ]]
    assert_no_success "$fixture/wp-race-$mode.log"
done
[[ -z $(ls -A "$fixture" | grep '^\.cleanup-branches-plan') ]]
[[ -z $(ls -A "$wp_dir" | grep '^\.cleanup-branches-plan') ]]

# 11c. Uncommitted content inside an initialized submodule (ORB-36668): a gitlink diff
#      does not carry it, so the worktree is kept with every byte on disk. A clean
#      submodule beside an outer edit stays recoverable from the patch.
sub_src="$fixture/sub-src"
init_repo "$sub_src" main

# Uninitialized gitlinks can hide local entries from both Git status and
# the recovery patch. Cover a late addition after planning plus empty and
# missing directory controls that remain recoverable.
repo="$fixture/uninitialized"
init_repo "$repo"
git -C "$repo" update-index --add --cacheinfo "160000,$(git -C "$sub_src" rev-parse HEAD),dep"
git -C "$repo" commit -qm gitlink
# Match an ordinary checkout of the base when replaying the recovery patches.
mkdir "$repo/dep"
for branch in candidate empty absent; do
    wt="$fixture/uninitialized-$branch-wt"
    git -C "$repo" worktree add -qb "$branch" "$wt"
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch "$branch") >/dev/null
    printf 'outer-%s\n' "$branch" >"$wt/outer-$branch"
done
wt="$fixture/uninitialized-candidate-wt"
mkdir -p "$wt/dep" "$fixture/uninitialized-empty-wt/dep"
if [[ -d "$fixture/uninitialized-absent-wt/dep" ]]; then
    rmdir "$fixture/uninitialized-absent-wt/dep"
fi
plan="$fixture/uninitialized.plan"
(cd "$repo" && "$script" --write-plan "$plan") >"$fixture/uninitialized-write.log" 2>&1
(cd "$repo" && "$script" --plan "$plan") >"$fixture/uninitialized-before.log" 2>&1
grep -Fq "  $wt  [FRESH]" "$fixture/uninitialized-before.log"

printf 'private-fixture-content\000\377\n' >"$fixture/uninitialized-expected"
cp "$fixture/uninitialized-expected" "$wt/dep/.local"
reason='SUBMODULE: uninitialized submodule directory contains local entries'
rc=0
(cd "$repo" && "$script" --plan "$plan") >"$fixture/uninitialized-stale.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -F "  $wt  [STALE:" "$fixture/uninitialized-stale.log" | grep -Fq "$reason"
rc=0
(cd "$repo" && "$script" --confirm --plan "$plan") >"$fixture/uninitialized-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -F "keeping worktree: $wt" "$fixture/uninitialized-apply.log" | grep -Fq "$reason"
cmp -s "$wt/dep/.local" "$fixture/uninitialized-expected"
git -C "$repo" show-ref --verify --quiet refs/heads/candidate
for branch in empty absent; do
    control="$fixture/uninitialized-$branch-wt"
    grep -Fq "  $control  [FRESH]" "$fixture/uninitialized-stale.log"
    [[ ! -e "$control" ]]
    assert_removed "$branch"
    patch=$(sed -n "s/^Saved dirty worktree patch: \(.*\) (worktree: .*branch: $branch)$/\1/p" "$fixture/uninitialized-apply.log")
    git -C "$repo" apply "$patch"
    cmp -s "$repo/outer-$branch" <(printf 'outer-%s\n' "$branch")
done
assert_file_keep "$wt" "$reason" "$fixture/uninitialized-kept"
[[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
cmp -s "$wt/dep/.local" "$fixture/uninitialized-expected"
cmp -s "$wt/outer-candidate" <(printf 'outer-candidate\n')
assert_private "$fixture/uninitialized-"*.log "$plan" "$fixture/uninitialized-kept.plan"

# A dangling metadata symlink is uncertain and must not be followed or treated
# as proof of an uninitialized checkout.
mv "$wt/dep/.local" "$fixture/uninitialized-original"
ln -s missing "$wt/dep/.git"
assert_file_keep "$wt" 'UNREADABLE: cannot verify submodule path state' "$fixture/uninitialized-metadata"
[[ -L "$wt/dep/.git" && $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
cmp -s "$wt/outer-candidate" <(printf 'outer-candidate\n')

# An initialized parent may look clean while an uninitialized nested gitlink
# contains local files. The verifier must inspect the nested path as well.
nested_src="$fixture/nested-src"
init_repo "$nested_src"
git -C "$nested_src" update-index --add --cacheinfo "160000,$(git -C "$sub_src" rev-parse HEAD),nested/dep"
git -C "$nested_src" commit -qm gitlink
repo="$fixture/nested"
wt="$fixture/nested-wt"
init_repo "$repo"
git -C "$repo" -c protocol.file.allow=always submodule add -q "$nested_src" parent
git -C "$repo" commit -qm submodule
git -C "$repo" worktree add -qb candidate "$wt"
git -C "$wt" -c protocol.file.allow=always submodule update --init -q
(cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
printf 'outer-nested\n' >"$wt/outer"
mkdir -p "$wt/parent/nested/dep"
cp "$fixture/uninitialized-expected" "$wt/parent/nested/dep/.local"
assert_file_keep "$wt" "$reason" "$fixture/nested-kept"
[[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
cmp -s "$wt/parent/nested/dep/.local" "$fixture/uninitialized-expected"
cmp -s "$wt/outer" <(printf 'outer-nested\n')
assert_private "$fixture/nested-kept-"*.log "$fixture/nested-kept.plan"

# Repeat with a file created after the recovery patch has been written.
repo="$fixture/gitlink-race"
wt="$fixture/gitlink-race-wt"
init_repo "$repo" main
git -C "$repo" update-index --add --cacheinfo "160000,$(git -C "$sub_src" rev-parse HEAD),dep"
git -C "$repo" commit -qm gitlink
git -C "$repo" worktree add -qb candidate "$wt"
(cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
mkdir -p "$wt/dep"
printf 'captured edit\n' >"$wt/a"
log="$fixture/gitlink-race.log"
plan="$fixture/gitlink-race.plan"
(cd "$repo" && "$script" --write-plan "$plan") >/dev/null
rc=0
(cd "$repo" && PATH="$fixture/git-shim:$PATH" REAL_GIT="$real_git" \
    RACE_GITDIR="$repo/.git" RACE_WT="$wt" RACE_KIND=gitlink \
    RACE_MARKER="$fixture/gitlink-race.marker" "$script" --confirm --plan "$plan") \
    >"$log" 2>&1 || rc=$?
[[ "$rc" -ne 0 && -f "$fixture/gitlink-race.marker" ]]
grep -Fq "$reason) before removal" "$log"
[[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
git -C "$repo" show-ref --verify --quiet refs/heads/candidate
cmp -s "$wt/dep/local" <(printf 'private-fixture-content\n')
cmp -s "$wt/a" <(printf 'captured edit\n')
assert_private "$log" "$plan"

printf 'a filter=fixture\n' >"$sub_src/.gitattributes"
git -C "$sub_src" add .gitattributes
git -C "$sub_src" commit -qm attributes
for case_name in sub-file sub-untracked sub-commit sub-normalized sub-uninitialized sub-clean; do
    repo="$fixture/$case_name"
    wt="$fixture/$case_name-wt"
    init_repo "$repo" main
    git -C "$repo" -c protocol.file.allow=always submodule add -q "$sub_src" dep >/dev/null 2>&1
    git -C "$repo" commit -qm "add submodule"
    git -C "$repo" worktree add -qb candidate "$wt"
    if [[ "$case_name" != sub-uninitialized ]]; then
        git -C "$wt" -c protocol.file.allow=always submodule update --init -q >/dev/null 2>&1
    fi
    (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
    printf 'outer-edit\n' >"$wt/a"
    case "$case_name" in
        sub-file) printf 'nested-edit\n' >"$wt/dep/a" ;;
        sub-untracked) printf 'nested-untracked\n' >"$wt/dep/new" ;;
        sub-commit)
            printf 'nested-commit\n' >"$wt/dep/a"
            git -C "$wt/dep" commit -qam "nested commit"
            ;;
        sub-normalized)
            git -C "$wt/dep" config --local filter.fixture.clean "sed '/^local-only /d'"
            printf 'local-only private-fixture-content\n' >>"$wt/dep/a"
            cp "$wt/dep/a" "$fixture/sub-normalized-expected"
            # Refresh the cached file size through the filter. The resulting
            # index must still match HEAD while the local line remains on disk.
            git -C "$wt/dep" add a
            git -C "$wt/dep" diff --cached --quiet HEAD
            [[ -z $(git -C "$wt/dep" status --porcelain) ]]
            ;;
        sub-uninitialized)
            printf 'private-fixture-content\n' >"$wt/dep/"$'\n'
            cp "$wt/dep/"$'\n' "$fixture/sub-uninitialized-expected"
            [[ -z $(git -C "$wt" ls-files --others) ]]
            ;;
        sub-clean) ;;
    esac
    rc=0
    log="$fixture/$case_name.log"
    (cd "$repo" && "$script" --confirm) >"$log" 2>&1 || rc=$?
    if [[ "$case_name" == sub-clean ]]; then
        # Git may refuse removal of an initialized submodule. Either outcome
        # must preserve the outer edit and report the matching status.
        if [[ -d "$wt" ]]; then
            [[ "$rc" -eq 1 ]]
            grep -Fq "failed to remove worktree: $wt" "$log"
            [[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
            git -C "$repo" show-ref --verify --quiet refs/heads/candidate
            cmp "$wt/a" <(printf 'outer-edit\n')
        else
            [[ "$rc" -eq 0 ]]
            assert_removed candidate
            patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$log")
            [[ -s "$patch" ]]
            git -C "$repo" apply -- "$patch"
            cmp "$repo/a" <(printf 'outer-edit\n')
        fi
        continue
    fi
    [[ "$rc" -ne 0 ]]
    grep -q 'keeping' "$fixture/$case_name.log"
    [[ -d "$wt" ]]
    [[ $(cat "$wt/a") == outer-edit ]]
    case "$case_name" in
        sub-file) [[ $(cat "$wt/dep/a") == nested-edit ]] ;;
        sub-untracked) [[ $(cat "$wt/dep/new") == nested-untracked ]] ;;
        sub-commit) [[ $(git -C "$wt/dep" log -1 --format=%s) == "nested commit" ]] ;;
        sub-normalized)
            cmp "$fixture/sub-normalized-expected" "$wt/dep/a"
            grep -Fq 'cannot verify checkout bytes against the recorded commit' "$fixture/$case_name.log"
            ;;
        sub-uninitialized)
            cmp "$fixture/sub-uninitialized-expected" "$wt/dep/"$'\n'
            grep -Fq 'uninitialized submodule directory contains local entries' "$fixture/$case_name.log"
            assert_private "$fixture/$case_name.log"
            ;;
    esac
    git -C "$repo" show-ref --verify --quiet refs/heads/candidate
done

# An otherwise recoverable outer edit must not allow removal when tracked
# bytes are hidden by index flags in the worktree or a nested submodule.
flag_reason='INDEX FLAGS: assume-unchanged or skip-worktree entries may hide tracked edits'
sub_parent="$fixture/sub-parent"
init_repo "$sub_parent"
git -C "$sub_parent" -c protocol.file.allow=always submodule add -q "$sub_src" nested
git -C "$sub_parent" commit -qm 'add nested submodule'
printf 'private-fixture-content\000\377\n\n' >"$fixture/hidden-expected"
printf 'visible edit\n' >"$fixture/visible-expected"
for location in outer nested; do
    for flag in assume-unchanged skip-worktree both; do
        log="$fixture/flags-$location-$flag"
        repo="$log-repo"
        wt="$log-wt"
        init_repo "$repo"
        if [[ "$location" == nested ]]; then
            git -C "$repo" -c protocol.file.allow=always submodule add -q "$sub_parent" dep
            git -C "$repo" commit -qm 'add submodule'
        fi
        git -C "$repo" worktree add -qb candidate "$wt"
        flagged_dir="$wt"
        if [[ "$location" == nested ]]; then
            git -C "$wt" -c protocol.file.allow=always submodule update --init --recursive -q
            flagged_dir="$wt/dep/nested"
        fi
        (cd "$repo" && "$script" --claim-worktree "$wt" --claim-branch candidate) >/dev/null
        branch_tip=$(git -C "$repo" rev-parse refs/heads/candidate)
        cp "$fixture/visible-expected" "$wt/visible"
        plan="$log-before.plan"
        (cd "$repo" && "$script" --write-plan "$plan") >"$log-before-write.log" 2>&1
        (cd "$repo" && "$script" --plan "$plan") >"$log-before-validate.log" 2>&1
        grep -Fq "  $wt  [FRESH]" "$log-before-validate.log"

        if [[ "$flag" != skip-worktree ]]; then
            git -C "$flagged_dir" update-index --assume-unchanged a
        fi
        if [[ "$flag" != assume-unchanged ]]; then
            git -C "$flagged_dir" update-index --skip-worktree a
        fi
        cp "$fixture/hidden-expected" "$flagged_dir/a"

        rc=0
        (cd "$repo" && "$script" --plan "$plan") >"$log-stale.log" 2>&1 || rc=$?
        [[ "$rc" -ne 0 ]]
        grep -F "  $wt  [STALE:" "$log-stale.log" | grep -Fq "$flag_reason"
        rc=0
        (cd "$repo" && "$script" --confirm --plan "$plan") >"$log-stale-confirm.log" 2>&1 || rc=$?
        [[ "$rc" -ne 0 ]]
        grep -F "keeping worktree: $wt" "$log-stale-confirm.log" | grep -Fq "$flag_reason"

        assert_file_keep "$wt" "$flag_reason" "$log"
        [[ $(git -C "$wt" symbolic-ref HEAD) == refs/heads/candidate ]]
        [[ $(git -C "$repo" rev-parse refs/heads/candidate) == "$branch_tip" ]]
        cmp -s "$flagged_dir/a" "$fixture/hidden-expected"
        cmp -s "$wt/visible" "$fixture/visible-expected"
        assert_private "$log"-*.log "$plan" "$log.plan"

        # The same content is recoverable once ordinary tracked diffs see it.
        if [[ "$location" == outer && "$flag" == both ]]; then
            git -C "$wt" update-index --no-assume-unchanged a
            git -C "$wt" update-index --no-skip-worktree a
            control_plan="$log-control.plan"
            (cd "$repo" && "$script" --write-plan "$control_plan") >/dev/null
            (cd "$repo" && "$script" --confirm --plan "$control_plan") >"$log-control.log" 2>&1
            [[ ! -e "$wt" ]]
            assert_removed candidate
            patch=$(sed -n 's/^Saved dirty worktree patch: \(.*\) (worktree: .*$/\1/p' "$log-control.log")
            [[ -s "$patch" ]]
            git -C "$repo" apply "$patch"
            cmp -s "$repo/a" "$fixture/hidden-expected"
            cmp -s "$repo/visible" "$fixture/visible-expected"
            assert_private "$log-control.log" "$control_plan"
        fi
    done
done

# 12. Owned branch in use by a retained worktree's in-progress rebase (detached
#     in porcelain, named by rebase-merge/head-name) stays at its tip and is
#     reported as kept, through both fresh --confirm and a pinned plan.
repo="$fixture/rebase-in-use"
wt="$fixture/rebase-in-use-wt"
init_repo "$repo" main
git -C "$repo" worktree add -qb feature "$wt"
# Branch is owned; the worktree is deliberately not claimed, so it is retained.
(cd "$repo" && "$script" --claim-branch feature) >/dev/null
printf 'main-change\n' >"$repo/a"
git -C "$repo" commit -qam main-change
printf 'feature-change\n' >"$wt/a"
git -C "$wt" commit -qam feature-change
feature_tip=$(git -C "$repo" rev-parse refs/heads/feature)
rc=0
git -C "$wt" rebase main >"$fixture/rebase-start.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
# Porcelain sees only a detached HEAD; Git itself still refuses branch -D.
git -C "$repo" worktree list --porcelain >"$fixture/rebase-porcelain.txt"
grep -q '^detached$' "$fixture/rebase-porcelain.txt"
rc=0
git -C "$repo" branch -D feature >"$fixture/rebase-branch-d.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
grep -q 'used by worktree' "$fixture/rebase-branch-d.log"
[[ $(git -C "$repo" rev-parse refs/heads/feature) == "$feature_tip" ]]

(cd "$repo" && "$script") >"$fixture/rebase-dry.log" 2>&1
grep -q 'feature' "$fixture/rebase-dry.log"
grep -q 'in-progress rebase' "$fixture/rebase-dry.log"

(cd "$repo" && "$script" --confirm) >"$fixture/rebase-confirm.log" 2>&1
[[ -d "$wt" ]]
[[ $(git -C "$repo" rev-parse refs/heads/feature) == "$feature_tip" ]]
grep -q 'Keeping branch.*feature' "$fixture/rebase-confirm.log"
grep -q 'in-progress rebase' "$fixture/rebase-confirm.log"
git -C "$wt" status >"$fixture/rebase-status.txt" 2>&1
grep -qi 'rebase in progress' "$fixture/rebase-status.txt"

# Same protection on the pinned-plan path: a standalone owned branch planned
# for deletion, then checked out and rebased by a new worktree, is kept.
git -C "$repo" branch planned-br "$feature_tip"
(cd "$repo" && "$script" --claim-branch planned-br) >/dev/null
rebase_plan="$fixture/rebase.plan"
(cd "$repo" && "$script" --write-plan "$rebase_plan") >/dev/null
planned_wt="$fixture/rebase-planned-wt"
git -C "$repo" worktree add -q "$planned_wt" planned-br
rc=0
git -C "$planned_wt" rebase main >"$fixture/rebase-planned-start.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
rc=0
(cd "$repo" && "$script" --confirm --plan "$rebase_plan") >"$fixture/rebase-plan-apply.log" 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
[[ -d "$planned_wt" ]]
[[ $(git -C "$repo" rev-parse refs/heads/planned-br) == "$feature_tip" ]]
grep -q 'in use by in-progress rebase' "$fixture/rebase-plan-apply.log"
grep -q 'keeping branch: planned-br' "$fixture/rebase-plan-apply.log"

# A missing registration still has rebase state in its admin directory. Test
# a fresh confirmation and a plan made before the branch enters a rebase.
for mode in fresh pinned; do
    repo="$fixture/missing-rebase-$mode"
    wt="$fixture/missing-rebase-$mode-wt"
    init_repo "$repo"
    git -C "$repo" branch feature
    (cd "$repo" && "$script" --claim-branch feature) >/dev/null
    git -C "$repo" worktree add -q "$wt" feature
    printf 'feature-change\n' >"$wt/a"
    git -C "$wt" commit -qam feature-change
    feature_tip=$(git -C "$repo" rev-parse refs/heads/feature)
    if [[ "$mode" == pinned ]]; then
        git -C "$repo" worktree remove "$wt"
        (cd "$repo" && "$script" --write-plan "$fixture/missing-rebase.plan") >/dev/null
        git -C "$repo" worktree add -q "$wt" feature
    fi
    printf 'main-change\n' >"$repo/a"
    git -C "$repo" commit -qam main-change
    rc=0
    git -C "$wt" rebase main >"$fixture/missing-rebase-$mode-start.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    mv "$wt" "$wt-moved"
    git -C "$repo" worktree list --porcelain >"$fixture/missing-rebase-$mode-porcelain"
    grep -q '^prunable ' "$fixture/missing-rebase-$mode-porcelain"
    opts=(--confirm)
    if [[ "$mode" == pinned ]]; then opts+=(--plan "$fixture/missing-rebase.plan"); fi
    rc=0
    (cd "$repo" && "$script" "${opts[@]}") >"$fixture/missing-rebase-$mode.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    [[ $(git -C "$repo" rev-parse refs/heads/feature) == "$feature_tip" ]]
    grep -qi 'keeping branch.*feature' "$fixture/missing-rebase-$mode.log"
    grep -q 'in use by in-progress rebase' "$fixture/missing-rebase-$mode.log"
done

# A duplicate registration makes the admin directory ambiguous. Neither a
# fresh confirmation nor an older plan may delete a potentially used branch.
admin_root="$repo/.git/worktrees"
admin_dir="$admin_root/$(basename "$wt")"
cp -R "$admin_dir" "$admin_root/duplicate"
for mode in fresh pinned; do
    opts=(--confirm)
    if [[ "$mode" == pinned ]]; then opts+=(--plan "$fixture/missing-rebase.plan"); fi
    rc=0
    (cd "$repo" && "$script" "${opts[@]}") >"$fixture/ambiguous-rebase-$mode.log" 2>&1 || rc=$?
    [[ "$rc" -ne 0 ]]
    [[ $(git -C "$repo" rev-parse refs/heads/feature) == "$feature_tip" ]]
    grep -q 'rebase state cannot be determined' "$fixture/ambiguous-rebase-$mode.log"
done

# 13. Claiming protected targets is refused.
rc=0
(cd "$repo" && "$script" --claim-worktree "$repo") >/dev/null 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]
rc=0
(cd "$repo" && "$script" --claim-branch main) >/dev/null 2>&1 || rc=$?
[[ "$rc" -ne 0 ]]

echo 'cleanup-branches fixture tests passed'
