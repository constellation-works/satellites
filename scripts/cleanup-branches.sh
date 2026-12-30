#!/usr/bin/env bash
# Safely inspect or remove positively owned linked worktrees and local branches.
#
# Ownership and safety contract (STD-03 R29):
# - Never infer ownership from path, branch name, or absence of another claim.
# - Only linked worktrees with a valid <wt_gitdir>/cleanup-branches.owner record
#   and local branches with valid repo-local branch.<name>.cleanup* records are
#   eligible for removal.
# - Primary and invoking checkouts, main, agent-main, and their checked-out
#   branches are always protected.
# - Unowned, ambiguous, unreadable, locked, missing, changed, staged, or
#   ignored targets are kept and reported, as are checkouts with index flags
#   that can hide tracked edits.
# - A branch in use by a retained worktree's in-progress rebase (detached in
#   porcelain, named by its rebase head-name) is kept at its tip and reported.
# - Never runs `git worktree prune`; missing registrations are kept and reported.
# - Unique (unmerged) commits on owned detached worktrees or owned branches are
#   preserved in verified recovery refs under refs/cleanup-recovery/... before
#   deletion.
# - Pins each removable worktree's recoverable file changes, HEAD, and identity.
#   Direct --confirm uses the same verifier as --confirm --plan and deletes
#   branches with compare-and-set (`git update-ref -d <ref> <expected_oid>`).
# - Never prompts or reads stdin; --confirm is the only confirmation flag.
#
# WARNING: Do not run with --confirm on a host where an Orbit drain is in
# progress.

set -euo pipefail
export GIT_TERMINAL_PROMPT=0

usage() {
    cat <<'EOF'
Usage: cleanup-branches.sh [OPTIONS]

Inspect or remove positively owned linked worktrees and local branches.
The primary and invoking checkouts, main, agent-main, and their checked-out
branches are always protected. Unowned, ambiguous, missing, locked, unreadable,
changed, staged, and ignored targets are kept and reported, never removed.

Modes:
  (no mode flags)         Dry run: classify worktrees and branches and print what
                          would be removed vs kept; change nothing.
  --write-plan <file>     Dry run and atomically write a pinned cleanup plan.
                          Requires an absent destination and Perl; use a fresh
                          path for each plan. Existing files are never replaced.
  --plan <file>           Validate a pinned cleanup plan without deleting anything,
                          or apply it when combined with --confirm. Plans without
                          file fingerprints must be recreated at a fresh path.
  --confirm               Remove positively owned, unchanged targets (from --plan
                          when supplied, or from a fresh pinned plan): preserve
                          unique commits in recovery refs, save unstaged edits as
                          patches, re-verify targets before deletion, and delete
                          branches with compare-and-set (DESTRUCTIVE).
                          A failed ownership cleanup retains the branch. Check
                          its state before making a fresh claim.
  --claim-worktree <path> Record positive ownership for a linked worktree
                          (repeatable; refuses protected or ambiguous targets).
  --claim-branch <name>   Record positive ownership for a local branch
                          (repeatable; refuses protected or ambiguous targets).
  --owner <label>         Owner label for --claim-* (default: cleanup-branches).
  -h, --help              Show this help and exit.

Uninitialized submodule paths must be absent or verifiably empty.
Cleanup keeps the worktree if Perl cannot verify a submodule path.

Never runs `git worktree prune`. Missing registrations are kept and reported.
Staged or ignored files keep the worktree in preview and apply. So do
assume-unchanged or skip-worktree entries in its index or an initialized
submodule's index. Cleanup replays the patch and checks file bytes and
executable status, even when Git filters or line endings mask changes.
Unverifiable state or edits since planning make removal stale. Stop writers
during cleanup because verification and removal cannot be atomic.
Do not run with --confirm on a host where an Orbit drain is in progress.
EOF
}

validate_owner_label() {
    local label=$1
    [[ -n "$label" ]] || return 1
    case "$label" in
        *[!A-Za-z0-9._:@/-]*) return 1 ;;
    esac
    return 0
}

caller_pwd=$(pwd && printf '\001')
caller_pwd=${caller_pwd%$'\001'}
caller_pwd=${caller_pwd%$'\n'}

resolve_caller_path() {
    local raw=$1
    case "$raw" in
        /*) printf '%s\001' "$raw" ;;
        *) printf '%s/%s\001' "$caller_pwd" "$raw" ;;
    esac
}

confirm=0
write_plan_path=""
plan_path=""
owner_arg=""
owner_label_default="cleanup-branches"
claim_worktrees=()
claim_branches=()

while [[ $# -gt 0 ]]; do
    case "$1" in
        --confirm)
            confirm=1
            shift
            ;;
        --write-plan)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "cleanup-branches: error: --write-plan requires a file path" >&2
                exit 2
            fi
            if [[ -n "$write_plan_path" ]]; then
                echo "cleanup-branches: error: --write-plan may be specified only once" >&2
                exit 2
            fi
            write_plan_path=$(resolve_caller_path "$2")
            write_plan_path=${write_plan_path%$'\001'}
            shift 2
            ;;
        --plan)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "cleanup-branches: error: --plan requires a file path" >&2
                exit 2
            fi
            if [[ -n "$plan_path" ]]; then
                echo "cleanup-branches: error: --plan may be specified only once" >&2
                exit 2
            fi
            plan_path=$(resolve_caller_path "$2")
            plan_path=${plan_path%$'\001'}
            shift 2
            ;;
        --claim-worktree)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "cleanup-branches: error: --claim-worktree requires a path" >&2
                exit 2
            fi
            resolved_arg=$(resolve_caller_path "$2")
            resolved_arg=${resolved_arg%$'\001'}
            claim_worktrees+=("$resolved_arg")
            shift 2
            ;;
        --claim-branch)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "cleanup-branches: error: --claim-branch requires a branch name" >&2
                exit 2
            fi
            claim_branches+=("$2")
            shift 2
            ;;
        --owner)
            if [[ $# -lt 2 || -z "$2" ]]; then
                echo "cleanup-branches: error: --owner requires a non-empty label" >&2
                exit 2
            fi
            if ! validate_owner_label "$2"; then
                echo "cleanup-branches: error: invalid owner label '$2'" >&2
                exit 2
            fi
            owner_arg=$2
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "cleanup-branches: error: unknown argument '$1' (pass --help for usage)" >&2
            exit 2
            ;;
    esac
done

claim_mode=0
if [[ "${#claim_worktrees[@]}" -gt 0 || "${#claim_branches[@]}" -gt 0 ]]; then
    claim_mode=1
fi

if [[ "$claim_mode" -eq 1 ]]; then
    if [[ "$confirm" -eq 1 || -n "$write_plan_path" || -n "$plan_path" ]]; then
        echo "cleanup-branches: error: --claim-* cannot be combined with --confirm, --write-plan, or --plan" >&2
        exit 2
    fi
elif [[ -n "$owner_arg" ]]; then
    echo "cleanup-branches: error: --owner requires --claim-worktree or --claim-branch" >&2
    exit 2
fi

if [[ -n "$write_plan_path" && ( "$confirm" -eq 1 || -n "$plan_path" ) ]]; then
    echo "cleanup-branches: error: --write-plan cannot be combined with --confirm or --plan" >&2
    exit 2
fi

# Ensure we're in the invoking tree's root (the primary worktree or a linked one).
root=$(git rev-parse --show-toplevel && printf '\001')
root=${root%$'\001'}
cd "${root%$'\n'}"

canonical_path() {
    local target=$1
    local out=""
    if out=$(cd "$target" 2>/dev/null && pwd -P && printf '\001'); then
        out=${out%$'\001'}
        out=${out%$'\n'}
        printf '%s\001' "$out"
        return 0
    fi
    return 1
}

invoking_path=$(pwd -P && printf '\001')
invoking_path=${invoking_path%$'\001'}
invoking_path=${invoking_path%$'\n'}

raw_common_git_dir=$(git rev-parse --git-common-dir </dev/null && printf '\001')
raw_common_git_dir=${raw_common_git_dir%$'\001'}
raw_common_git_dir=${raw_common_git_dir%$'\n'}
if ! common_git_dir=$(canonical_path "$raw_common_git_dir"); then
    echo "cleanup-branches: failed to resolve common git directory" >&2
    exit 1
fi
common_git_dir=${common_git_dir%$'\001'}
repo_config_file="$common_git_dir/config"

# TMPDIR can be inside a disposable checkout, even through a symlink.
# Keep scratch files and recovery patches in the physical common Git directory.
inventory_dir=$(mktemp -d "$common_git_dir/cleanup-branches-inv.XXXXXX")
trap 'rm -rf "$inventory_dir"' EXIT
worktree_patch="$inventory_dir/worktree.patch"

empty_blob_oid=$(git hash-object --stdin </dev/null)
zero_oid=${empty_blob_oid//[0-9a-f]/0}

hash_string() {
    printf '%s' "$1" | git hash-object --stdin
}

hash_file() {
    git hash-object "$1" </dev/null
}

is_valid_oid() {
    local oid=$1
    local len=${#oid}
    if [[ "$len" -ne 40 && "$len" -ne 64 ]]; then
        return 1
    fi
    case "$oid" in
        *[!0-9a-f]*) return 1 ;;
    esac
    local non_zero=${oid//0/}
    [[ -n "$non_zero" ]]
}

token_seq=0
generate_token() {
    token_seq=$((token_seq + 1))
    local rand=""
    if [[ -r /dev/urandom ]]; then
        rand=$(od -An -tx1 -N16 /dev/urandom 2>/dev/null | tr -d ' \t\n\r') || rand=""
    fi
    printf '%s-%s-%s-%s-%s' "$(date +%s)" "$$" "$token_seq" "$RANDOM" "$rand" | git hash-object --stdin
}

# Portable POSIX octal encoding for arbitrary path bytes (no whitespace, safe on Bash 3.2).
oct_encode() {
    local val=$1
    if [[ -z "$val" ]]; then
        printf '%s' "-"
        return 0
    fi
    printf '%s' "$val" | od -An -v -to1 | tr -s ' \t\n\r' ',' | sed 's/^,//; s/,$//'
}

oct_decode() {
    local enc=$1
    if [[ "$enc" == "-" ]]; then
        printf '\001'
        return 0
    fi
    if [[ -z "$enc" ]]; then
        return 1
    fi
    case "$enc" in
        ,*|*,|*,,*) return 1 ;;
    esac
    local esc=""
    local byte=""
    local rest=$enc
    while [[ -n "$rest" ]]; do
        if [[ "$rest" == *,* ]]; then
            byte=${rest%%,*}
            rest=${rest#*,}
        else
            byte=$rest
            rest=""
        fi
        case "$byte" in
            000) return 1 ;;
            [0-3][0-7][0-7]) esc+="\\0$byte" ;;
            *) return 1 ;;
        esac
    done
    printf "%b\001" "$esc"
}

repo_common_dir_hash=$(hash_string "$common_git_dir")

has_agent_main=0
has_main=0
if git show-ref --verify --quiet refs/heads/agent-main </dev/null; then
    has_agent_main=1
fi
if git show-ref --verify --quiet refs/heads/main </dev/null; then
    has_main=1
fi

is_merged_commit() {
    local rev=$1
    if [[ "$has_agent_main" -eq 1 ]] && git merge-base --is-ancestor "$rev" refs/heads/agent-main </dev/null 2>/dev/null; then
        return 0
    fi
    if [[ "$has_main" -eq 1 ]] && git merge-base --is-ancestor "$rev" refs/heads/main </dev/null 2>/dev/null; then
        return 0
    fi
    return 1
}

is_protected_branch() {
    local b=$1
    [[ "$b" == "main" || "$b" == "agent-main" ]]
}

# lstat distinguishes a missing component from an unreadable one. Walk the
# gitlink path without following symlinks, then check every directory entry
# (including dotfiles) when there is no checkout metadata.
submodule_path_state() {
    perl -MErrno=ENOENT -e '
        my ($path, $relative) = @ARGV;
        exit 1 if $relative eq "";
        for my $component (split m{/}, $relative, -1) {
            exit 1 if $component eq "" || $component eq "." || $component eq "..";
            $path .= "/$component";
            if (!lstat($path)) {
                exit 1 unless $! == ENOENT;
                print "absent";
                exit 0;
            }
            if (-l _) {
                print "symlink";
                exit 0;
            }
            if (!-d _) {
                print "not-directory";
                exit 0;
            }
        }

        if (lstat("$path/.git")) {
            exit 1 unless -d _ || -f _;
            print "initialized";
            exit 0;
        }
        exit 1 unless $! == ENOENT;
        opendir my $entries, $path or exit 1;
        while (1) {
            $! = 0;
            my $entry = readdir $entries;
            if (!defined $entry) {
                exit 1 if $!;
                last;
            }
            next if $entry eq "." || $entry eq "..";
            print "nonempty";
            exit 0;
        }
        closedir $entries or exit 1;
        print "empty";
    ' -- "$1" "$2"
}

# Patches must not depend on user Git config (diff.external, textconv drivers,
# color.diff, diff.noprefix, diff.mnemonicPrefix). GIT_EXTERNAL_DIFF is covered
# by --no-ext-diff.
patch_diff_opts=(--no-ext-diff --no-textconv --no-color --no-renames --full-index --src-prefix=a/ --dst-prefix=b/)

# Do not follow a checkout path through a symlinked parent directory.
check_checkout_parents() {
    local dir=$1 parent=$2
    while [[ "$parent" == */* ]]; do
        parent=${parent%/*}
        [[ ! -L "$dir/$parent" ]] || return 1
    done
}

# Replay into a scratch index and object store, including for an empty
# patch. Git diff can omit changes through clean filters, line ending
# normalization or index flags. Compare the resulting blobs to the raw
# checkout bytes without consulting those conversions or stat shortcuts.
check_recovered_files() (
    local dir=$1 base=$2 patch_file=$3
    local objects=""
    objects=$(git -C "$dir" rev-parse --git-path objects </dev/null && printf '\001') || return 1
    objects=${objects%$'\n\001'}
    [[ "$objects" == /* ]] || objects="$dir/$objects"
    # Git parses alternates as a colon-separated list with C-style quoting.
    objects=${objects//\\/\\\\}
    objects=${objects//\"/\\\"}
    export GIT_ALTERNATE_OBJECT_DIRECTORIES="\"$objects\"${GIT_ALTERNATE_OBJECT_DIRECTORIES:+:$GIT_ALTERNATE_OBJECT_DIRECTORIES}"
    # Replays must never inherit another checkout's index or scratch blobs.
    local scratch
    scratch=$(mktemp -d "$inventory_dir/replay.XXXXXX") || return 1
    trap 'rm -rf -- "$scratch"' EXIT
    export GIT_INDEX_FILE="$scratch/index"
    export GIT_OBJECT_DIRECTORY="$scratch/objects"
    mkdir "$GIT_OBJECT_DIRECTORY" || return 1
    local -a recovery_git=(git -C "$dir" -c core.splitIndex=false -c core.fsmonitor=false -c core.sparseCheckout=false -c core.ignoreCase=false)
    "${recovery_git[@]}" read-tree --reset "$base" </dev/null || return 1
    if [[ -n "$patch_file" && -s "$patch_file" ]]; then
        "${recovery_git[@]}" apply --cached --whitespace=nowarn -- "$patch_file" </dev/null || return 1
    fi

    # Every checkout path must be in the replayed index. No excludes: ignored
    # paths and tracked paths omitted by the replay would also be lost.
    "${recovery_git[@]}" ls-files --others -z </dev/null >"$scratch/others" || return 1
    [[ ! -s "$scratch/others" ]] || return 1
    "${recovery_git[@]}" ls-files --stage -z </dev/null >"$scratch/entries" || return 1

    local entry="" mode="" rest="" expected="" rel_path="" path="" actual=""
    while IFS= read -r -d '' entry; do
        mode=${entry%% *}
        case "$mode" in
            160000) continue ;; # Gitlinks are checked separately.
            100644|100755|120000) ;;
            *) return 1 ;;
        esac
        rest=${entry#* }
        expected=${rest%% *}
        rel_path=${entry#*$'\t'}
        path="$dir/$rel_path"
        check_checkout_parents "$dir" "$rel_path" || return 1
        if [[ "$mode" == 120000 ]]; then
            [[ -L "$path" ]] || return 1
            # Keep trailing newlines in the link itself, with no output delimiter.
            actual=$(readlink -n "$path" | git -C "$dir" hash-object --stdin) || return 1
        else
            [[ -f "$path" && ! -L "$path" ]] || return 1
            # core.fileMode=false can hide a change even for identical bytes.
            if [[ "$mode" == 100755 ]]; then
                [[ -x "$path" ]] || return 1
            else
                [[ ! -x "$path" ]] || return 1
            fi
            actual=$(git -C "$dir" hash-object --no-filters -- "$path" </dev/null) || return 1
        fi
        [[ "$actual" == "$expected" ]] || return 1
    done <"$scratch/entries"
)

# Trust the patch only when the worktree and its initialized submodules have
# no index flags that can hide tracked edits. The patch records a submodule
# only as a gitlink, so each initialized submodule must be clean, have no
# ignored files, and sit at its recorded commit (STD-03 R29, R30). Fail
# closed on read errors without reporting filenames or contents.
check_submodules_captured() {
    local dir=$1
    local rec="" mode="" rest="" sha="" rel_path="" sub=""
    local index_list="$inventory_dir/submodule-index.$$.${#dir}"
    if ! git -C "$dir" ls-files -v -s -z </dev/null >"$index_list"; then
        worktree_keep_reason="UNREADABLE: failed to inspect tracked index entries"
        return 1
    fi
    local -a gitlinks=()
    while IFS= read -r -d '' rec; do
        # -v uses S for skip-worktree and lowercases any tag for
        # assume-unchanged, including s when both flags are set.
        case "${rec:0:1}" in
            S|[[:lower:]])
                worktree_keep_reason="INDEX FLAGS: assume-unchanged or skip-worktree entries may hide tracked edits"
                return 1
                ;;
        esac
        rest=${rec#* }
        mode=${rest%% *}
        [[ "$mode" == 160000 ]] || continue
        rest=${rest#* }
        sha=${rest%% *}
        rel_path=${rec#*$'\t'}
        gitlinks+=("$sha"$'\t'"$rel_path")
    done <"$index_list"
    rm -f "$index_list"

    local entry="" path_state="" checkout_prefix="" status_out="" head_oid=""
    for entry in "${gitlinks[@]+"${gitlinks[@]}"}"; do
        sha=${entry%%$'\t'*}
        rel_path=${entry#*$'\t'}
        sub="$dir/$rel_path"
        if ! path_state=$(submodule_path_state "$dir" "$rel_path"); then
            worktree_keep_reason="UNREADABLE: cannot verify submodule path state"
            return 1
        fi
        case "$path_state" in
            absent|empty) continue ;;
            initialized) ;;
            symlink) worktree_keep_reason="SUBMODULE: submodule path crosses a symlink"; return 1 ;;
            not-directory) worktree_keep_reason="SUBMODULE: submodule path is not a directory"; return 1 ;;
            nonempty) worktree_keep_reason="SUBMODULE: uninitialized submodule directory contains local entries"; return 1 ;;
            *) worktree_keep_reason="UNREADABLE: cannot verify submodule path state"; return 1 ;;
        esac
        # Invalid checkout metadata can make Git discover the enclosing repo.
        if ! checkout_prefix=$(git -C "$sub" rev-parse --show-prefix </dev/null && printf '\001') ||
            [[ "$checkout_prefix" != $'\n\001' ]]; then
            worktree_keep_reason="UNREADABLE: cannot verify submodule checkout root"
            return 1
        fi
        if ! status_out=$(GIT_OPTIONAL_LOCKS=0 git -C "$sub" status --porcelain=v1 -z --untracked-files=all --ignored --ignore-submodules=none </dev/null 2>/dev/null && printf '\001'); then
            worktree_keep_reason="UNREADABLE: failed to read submodule status"
            return 1
        fi
        if [[ "$status_out" != $'\001' ]]; then
            worktree_keep_reason="SUBMODULE: submodule has changes the patch cannot capture"
            return 1
        fi
        if ! head_oid=$(git -C "$sub" rev-parse --verify -q HEAD </dev/null 2>/dev/null) || [[ "$head_oid" != "$sha" ]]; then
            worktree_keep_reason="SUBMODULE: submodule is not at the recorded commit"
            return 1
        fi
        if ! check_submodules_captured "$sub"; then
            return 1
        fi
        if ! check_recovered_files "$sub" "$sha" ""; then
            worktree_keep_reason="SUBMODULE: cannot verify checkout bytes against the recorded commit"
            return 1
        fi
    done
    return 0
}

write_worktree_patch() {
    local wt_path=$1
    local base=$2
    local patch_file=$3

    if ! GIT_OPTIONAL_LOCKS=0 git -C "$wt_path" diff "${patch_diff_opts[@]}" --binary \
        --ignore-submodules=none "$base" -- </dev/null >"$patch_file"; then
        return 1
    fi

    local untracked_list="$inventory_dir/untracked"
    if ! git -C "$wt_path" ls-files --others --exclude-standard -z </dev/null >"$untracked_list"; then
        return 1
    fi

    local rel_path=""
    while IFS= read -r -d '' rel_path; do
        [[ -n "$rel_path" ]] || continue
        # Git treats a lone '-' as stdin in --no-index mode.
        if [[ "$rel_path" == - || ( ! -f "$wt_path/$rel_path" && ! -L "$wt_path/$rel_path" ) ]]; then
            return 1
        fi
        local diff_rc=0
        (cd "$wt_path" && git diff "${patch_diff_opts[@]}" --no-index --binary -- /dev/null "$rel_path" </dev/null) >>"$patch_file" || diff_rc=$?
        if [[ "$diff_rc" -ne 1 ]]; then
            return 1
        fi
    done <"$untracked_list"
    return 0
}

# Capture the same bytes for planning, validation, and recovery. Even an
# empty patch must account for the checkout. Unsafe states share a keep reason.
capture_worktree_files() {
    local wt_path=$1
    local base=$2
    worktree_keep_reason=""
    worktree_patch_hash=""

    # A worktree patch cannot preserve the index or ignored files. Never
    # disclose paths or contents discovered by these checks.
    if ! git -C "$wt_path" diff --cached --quiet --no-ext-diff --ignore-submodules=none "$base" -- </dev/null 2>/dev/null; then
        worktree_keep_reason="STAGED: staged changes or index check failure"
        return 1
    fi
    if ! git -C "$wt_path" ls-files --others --ignored --exclude-standard -z </dev/null >"$inventory_dir/ignored" 2>/dev/null; then
        worktree_keep_reason="UNREADABLE: failed to check ignored files"
        return 1
    fi
    if [[ -s "$inventory_dir/ignored" ]]; then
        worktree_keep_reason="IGNORED: ignored files present"
        return 1
    fi
    check_submodules_captured "$wt_path" 2>/dev/null || return 1
    if ! write_worktree_patch "$wt_path" "$base" "$worktree_patch" 2>/dev/null; then
        worktree_keep_reason="UNRECOVERABLE: failed to capture worktree files as a patch"
        return 1
    fi
    if ! check_recovered_files "$wt_path" "$base" "$worktree_patch" 2>/dev/null ||
        ! worktree_patch_hash=$(git hash-object --stdin <"$worktree_patch"); then
        worktree_keep_reason="UNRECOVERABLE: cannot verify that recovery patch preserves worktree bytes and executable status"
        return 1
    fi
}

# Resolve a linked worktree's admin directory under <common_git_dir>/worktrees/<id>.
# Sets resolved_gd_status (ok|missing|ambiguous), resolved_gd_path, resolved_gd_id.
resolve_linked_gitdir() {
    local wt_path=$1
    local wt_canon=$2
    local wt_prunable=$3
    resolved_gd_status="ambiguous"
    resolved_gd_path=""
    resolved_gd_id=""

    if [[ ! -e "$wt_path" && ! -L "$wt_path" ]] || [[ "$wt_prunable" -eq 1 ]]; then
        resolved_gd_status="missing"
        return 0
    fi
    if [[ -L "$wt_path" || ! -d "$wt_path" ]]; then
        resolved_gd_status="ambiguous"
        return 0
    fi
    if [[ -z "$wt_canon" ]]; then
        resolved_gd_status="ambiguous"
        return 0
    fi
    if [[ ! -f "$wt_path/.git" || -L "$wt_path/.git" ]]; then
        resolved_gd_status="ambiguous"
        return 0
    fi

    local wt_admin_root="$common_git_dir/worktrees"
    if [[ ! -d "$wt_admin_root" ]]; then
        resolved_gd_status="ambiguous"
        return 0
    fi

    local match_count=0
    local matched_dir=""
    local matched_id=""
    local entry=""
    for entry in "$wt_admin_root"/*; do
        [[ -d "$entry" && ! -L "$entry" ]] || continue
        [[ -f "$entry/gitdir" && ! -L "$entry/gitdir" && -r "$entry/gitdir" ]] || continue
        local gd_raw=""
        gd_raw=$(cat "$entry/gitdir" && printf '\001') || continue
        gd_raw=${gd_raw%$'\001'}
        gd_raw=${gd_raw%$'\n'}
        case "$gd_raw" in
            */.git) ;;
            *) continue ;;
        esac
        local reg_path=${gd_raw%/.git}
        local reg_canon=""
        if reg_canon=$(canonical_path "$reg_path"); then
            reg_canon=${reg_canon%$'\001'}
        else
            reg_canon=""
        fi
        if [[ "$reg_canon" == "$wt_canon" || "$reg_path" == "$wt_path" ]]; then
            local entry_canon=""
            if entry_canon=$(canonical_path "$entry"); then
                entry_canon=${entry_canon%$'\001'}
                match_count=$((match_count + 1))
                matched_dir=$entry_canon
                matched_id=$(basename "$entry_canon")
            fi
        fi
    done

    if [[ "$match_count" -ne 1 ]]; then
        resolved_gd_status="ambiguous"
        return 0
    fi

    local actual_gd=""
    if ! actual_gd=$(git -C "$wt_canon" rev-parse --git-dir </dev/null 2>/dev/null && printf '\001'); then
        resolved_gd_status="ambiguous"
        return 0
    fi
    actual_gd=${actual_gd%$'\001'}
    actual_gd=${actual_gd%$'\n'}
    if [[ "$actual_gd" != /* ]]; then
        actual_gd="$wt_canon/$actual_gd"
    fi
    local actual_canon=""
    if ! actual_canon=$(canonical_path "$actual_gd"); then
        resolved_gd_status="ambiguous"
        return 0
    fi
    actual_canon=${actual_canon%$'\001'}

    if [[ "$actual_canon" != "$matched_dir" ]]; then
        resolved_gd_status="ambiguous"
        return 0
    fi

    resolved_gd_status="ok"
    resolved_gd_path=$matched_dir
    resolved_gd_id=$matched_id
    return 0
}

# Inspect a worktree gitdir for an in-progress rebase.
# `git worktree list --porcelain` reports a rebasing worktree as detached, so
# its branch is invisible there; Git itself still treats the branch named by
# <gitdir>/rebase-{merge,apply}/head-name as in use (git branch -D refuses it).
# Sets wt_rebase_branch (short name or ""), wt_in_rebase (0/1) and
# wt_rebase_unknown (0/1 when a rebase exists but its head-name is unreadable).
read_worktree_rebase() {
    local wt_gitdir=$1
    wt_rebase_branch=""
    wt_in_rebase=0
    wt_rebase_unknown=0
    [[ -n "$wt_gitdir" ]] || return 0
    local sub=""
    for sub in rebase-merge rebase-apply; do
        [[ -e "$wt_gitdir/$sub" || -L "$wt_gitdir/$sub" ]] || continue
        wt_in_rebase=1
        local head_file="$wt_gitdir/$sub/head-name"
        if [[ -L "$head_file" || ! -f "$head_file" || ! -r "$head_file" ]]; then
            wt_rebase_unknown=1
            continue
        fi
        local head_name=""
        IFS= read -r head_name <"$head_file" || head_name=""
        case "$head_name" in
            refs/heads/*)
                local branch_short=${head_name#refs/heads/}
                if [[ -z "$branch_short" ]]; then
                    wt_rebase_unknown=1
                elif [[ -n "$wt_rebase_branch" && "$wt_rebase_branch" != "$branch_short" ]]; then
                    wt_rebase_unknown=1
                else
                    wt_rebase_branch=$branch_short
                fi
                ;;
            "detached HEAD")
                ;;
            *)
                wt_rebase_unknown=1
                ;;
        esac
    done
    return 0
}

# Find the admin directory from its registered path when the checkout cannot
# be resolved. An incomplete inventory cannot establish a unique match.
find_registered_gitdir() {
    local wt_path=$1 entry gd_raw reg_path
    local matches=0 incomplete=0
    registered_gitdir=""
    [[ -d "$common_git_dir/worktrees" ]] || return 1
    for entry in "$common_git_dir"/worktrees/*; do
        [[ -e "$entry" || -L "$entry" ]] || continue
        if [[ ! -d "$entry" || -L "$entry" || ! -f "$entry/gitdir" || -L "$entry/gitdir" || ! -r "$entry/gitdir" ]]; then
            incomplete=1
            continue
        fi
        if ! gd_raw=$(cat "$entry/gitdir" && printf '\001'); then
            incomplete=1
            continue
        fi
        gd_raw=${gd_raw%$'\001'}
        gd_raw=${gd_raw%$'\n'}
        case "$gd_raw" in
            */.git) reg_path=${gd_raw%/.git} ;;
            *) incomplete=1; continue ;;
        esac
        if [[ "$reg_path" == "$wt_path" ]]; then
            matches=$((matches + 1))
            registered_gitdir=$entry
        fi
    done
    [[ "$matches" -eq 1 && "$incomplete" -eq 0 ]]
}

# Load full live worktree inventory into live_wt_* arrays.
load_live_worktrees() {
    local out_file="$inventory_dir/wt-live"
    if ! git worktree list --porcelain -z </dev/null >"$out_file"; then
        echo "cleanup-branches: failed to enumerate worktrees" >&2
        return 1
    fi

    live_wt_paths=()
    live_wt_canon_paths=()
    live_wt_heads=()
    live_wt_branch_refs=()
    live_wt_branches=()
    live_wt_detached=()
    live_wt_bare=()
    live_wt_locked=()
    live_wt_prunable=()
    live_wt_gitdirs=()
    live_wt_ids=()
    live_wt_gd_status=()
    live_wt_rebase_branches=()
    live_wt_in_rebase=()
    live_wt_rebase_unknown=()

    local rec_path=""
    local rec_head=""
    local rec_branch_ref=""
    local rec_detached=0
    local rec_bare=0
    local rec_locked=0
    local rec_prunable=0
    local field=""

    append_live_wt_record() {
        [[ -n "$rec_path" ]] || return 0
        local branch_short=""
        case "$rec_branch_ref" in
            refs/heads/*) branch_short=${rec_branch_ref#refs/heads/} ;;
            *) branch_short="" ;;
        esac
        local canon=""
        if [[ -d "$rec_path" && ! -L "$rec_path" ]]; then
            if canon=$(canonical_path "$rec_path"); then
                canon=${canon%$'\001'}
            else
                canon=""
            fi
        fi
        local idx=${#live_wt_paths[@]}
        live_wt_paths+=("$rec_path")
        live_wt_canon_paths+=("$canon")
        live_wt_heads+=("$rec_head")
        live_wt_branch_refs+=("$rec_branch_ref")
        live_wt_branches+=("$branch_short")
        live_wt_detached+=("$rec_detached")
        live_wt_bare+=("$rec_bare")
        live_wt_locked+=("$rec_locked")
        live_wt_prunable+=("$rec_prunable")
        if [[ "$idx" -eq 0 ]]; then
            live_wt_gitdirs+=("")
            live_wt_ids+=("")
            live_wt_gd_status+=("primary")
        else
            resolve_linked_gitdir "$rec_path" "$canon" "$rec_prunable"
            live_wt_gitdirs+=("$resolved_gd_path")
            live_wt_ids+=("$resolved_gd_id")
            live_wt_gd_status+=("$resolved_gd_status")
        fi
        local rebase_gitdir=""
        if [[ "$idx" -eq 0 ]]; then
            rebase_gitdir=$common_git_dir
        elif [[ -n "$resolved_gd_path" ]]; then
            rebase_gitdir=$resolved_gd_path
        fi
        if [[ "$idx" -ne 0 && -z "$rebase_gitdir" ]]; then
            if find_registered_gitdir "$rec_path"; then
                rebase_gitdir=$registered_gitdir
            fi
        fi
        read_worktree_rebase "$rebase_gitdir"
        if [[ -z "$rebase_gitdir" ]]; then
            wt_rebase_unknown=1
        fi
        live_wt_rebase_branches+=("$wt_rebase_branch")
        live_wt_in_rebase+=("$wt_in_rebase")
        live_wt_rebase_unknown+=("$wt_rebase_unknown")
    }

    while IFS= read -r -d '' field; do
        case "$field" in
            "worktree "*) rec_path=${field#worktree } ;;
            "HEAD "*) rec_head=${field#HEAD } ;;
            "branch "*) rec_branch_ref=${field#branch } ;;
            "detached") rec_detached=1 ;;
            "bare") rec_bare=1 ;;
            "locked"|"locked "*) rec_locked=1 ;;
            "prunable"|"prunable "*) rec_prunable=1 ;;
            "")
                append_live_wt_record
                rec_path=""
                rec_head=""
                rec_branch_ref=""
                rec_detached=0
                rec_bare=0
                rec_locked=0
                rec_prunable=0
                ;;
        esac
    done <"$out_file"
    append_live_wt_record

    if [[ "${#live_wt_paths[@]}" -eq 0 ]]; then
        echo "cleanup-branches: worktree inventory is empty" >&2
        return 1
    fi

    primary_path=${live_wt_paths[0]}
    primary_canon=${live_wt_canon_paths[0]}
    if [[ -z "$primary_canon" ]]; then
        primary_canon=$primary_path
    fi

    # Detect duplicate canonical paths or duplicate admin gitdirs across entries.
    local i=0 j=0
    for ((i = 1; i < ${#live_wt_paths[@]}; i++)); do
        for ((j = 0; j < ${#live_wt_paths[@]}; j++)); do
            [[ "$i" -eq "$j" ]] && continue
            if [[ -n "${live_wt_canon_paths[i]}" && "${live_wt_canon_paths[i]}" == "${live_wt_canon_paths[j]}" ]]; then
                live_wt_gd_status[i]="ambiguous"
            fi
            if [[ -n "${live_wt_gitdirs[i]}" && "${live_wt_gitdirs[i]}" == "${live_wt_gitdirs[j]}" ]]; then
                live_wt_gd_status[i]="ambiguous"
            fi
        done
    done
    return 0
}

# Read and validate <wt_gitdir>/cleanup-branches.owner.
# Sets wt_owner_state (owned|unowned|ambiguous), wt_owner_label, wt_owner_token,
# wt_owner_hash, wt_owner_reason.
read_worktree_owner() {
    local wt_gitdir=$1
    local wt_id=$2
    local wt_canon=$3
    wt_owner_state="ambiguous"
    wt_owner_label=""
    wt_owner_token=""
    wt_owner_hash=""
    wt_owner_reason=""

    local owner_file="$wt_gitdir/cleanup-branches.owner"
    if [[ ! -e "$owner_file" && ! -L "$owner_file" ]]; then
        wt_owner_state="unowned"
        wt_owner_reason="no owner record"
        return 0
    fi
    if [[ -L "$owner_file" || ! -f "$owner_file" || ! -r "$owner_file" ]]; then
        wt_owner_state="ambiguous"
        wt_owner_reason="owner record is not a readable regular file"
        return 0
    fi

    if ! wt_owner_hash=$(hash_file "$owner_file" 2>/dev/null); then
        wt_owner_state="ambiguous"
        wt_owner_reason="failed to hash owner record"
        return 0
    fi

    local seen_version=0 seen_owner=0 seen_token=0 seen_gitdir_id=0 seen_wt_hash=0
    local f_version="" f_owner="" f_token="" f_gitdir_id="" f_wt_hash=""
    local line=""
    while IFS= read -r line || [[ -n "$line" ]]; do
        case "$line" in
            version=*)
                seen_version=$((seen_version + 1))
                f_version=${line#version=}
                ;;
            owner=*)
                seen_owner=$((seen_owner + 1))
                f_owner=${line#owner=}
                ;;
            token=*)
                seen_token=$((seen_token + 1))
                f_token=${line#token=}
                ;;
            gitdir_id=*)
                seen_gitdir_id=$((seen_gitdir_id + 1))
                f_gitdir_id=${line#gitdir_id=}
                ;;
            worktree_hash=*)
                seen_wt_hash=$((seen_wt_hash + 1))
                f_wt_hash=${line#worktree_hash=}
                ;;
            *)
                wt_owner_state="ambiguous"
                wt_owner_reason="malformed or unknown line in owner record"
                return 0
                ;;
        esac
    done <"$owner_file"

    if [[ "$seen_version" -ne 1 || "$seen_owner" -ne 1 || "$seen_token" -ne 1 || "$seen_gitdir_id" -ne 1 || "$seen_wt_hash" -ne 1 ]]; then
        wt_owner_state="ambiguous"
        wt_owner_reason="incomplete or duplicate fields in owner record"
        return 0
    fi
    if [[ "$f_version" != "1" ]]; then
        wt_owner_state="ambiguous"
        wt_owner_reason="unsupported owner record version"
        return 0
    fi
    if ! validate_owner_label "$f_owner"; then
        wt_owner_state="ambiguous"
        wt_owner_reason="invalid owner label in owner record"
        return 0
    fi
    if ! is_valid_oid "$f_token"; then
        wt_owner_state="ambiguous"
        wt_owner_reason="invalid owner token in owner record"
        return 0
    fi
    if [[ "$f_gitdir_id" != "$wt_id" ]]; then
        wt_owner_state="ambiguous"
        wt_owner_reason="owner record gitdir_id mismatch"
        return 0
    fi
    local expected_wt_hash=""
    expected_wt_hash=$(hash_string "$wt_canon")
    if [[ "$f_wt_hash" != "$expected_wt_hash" ]]; then
        wt_owner_state="ambiguous"
        wt_owner_reason="owner record worktree path mismatch"
        return 0
    fi

    wt_owner_state="owned"
    wt_owner_label=$f_owner
    wt_owner_token=$f_token
    wt_owner_reason=""
    return 0
}

# Read single config key values from repo_config_file into cfg_vals[].
# Returns 0 on success (including key absent), 1 on git config error.
read_repo_config_all() {
    local key=$1
    local out_file="$inventory_dir/cfg-get"
    cfg_vals=()
    if [[ ! -f "$repo_config_file" || ! -r "$repo_config_file" ]]; then
        return 1
    fi
    local rc=0
    git config --file "$repo_config_file" --null --get-all "$key" </dev/null >"$out_file" 2>/dev/null || rc=$?
    if [[ "$rc" -eq 1 ]]; then
        return 0
    fi
    if [[ "$rc" -ne 0 ]]; then
        return 1
    fi
    local val=""
    while IFS= read -r -d '' val; do
        cfg_vals+=("$val")
    done <"$out_file"
    return 0
}

# Read and validate repo-local branch owner config for refs/heads/<branch>.
# Sets br_owner_state (owned|unowned|ambiguous), br_owner_label, br_owner_token,
# br_owner_reason.
read_branch_owner() {
    local branch=$1
    br_owner_state="ambiguous"
    br_owner_label=""
    br_owner_token=""
    br_owner_reason=""

    if ! read_repo_config_all "branch.$branch.cleanupOwner"; then
        br_owner_state="ambiguous"
        br_owner_reason="failed to read branch owner config"
        return 0
    fi
    local owner_count=${#cfg_vals[@]}
    local f_owner=""
    if [[ "$owner_count" -eq 1 ]]; then
        f_owner=${cfg_vals[0]}
    fi

    if ! read_repo_config_all "branch.$branch.cleanupToken"; then
        br_owner_state="ambiguous"
        br_owner_reason="failed to read branch token config"
        return 0
    fi
    local token_count=${#cfg_vals[@]}
    local f_token=""
    if [[ "$token_count" -eq 1 ]]; then
        f_token=${cfg_vals[0]}
    fi

    if ! read_repo_config_all "branch.$branch.cleanupRef"; then
        br_owner_state="ambiguous"
        br_owner_reason="failed to read branch ref config"
        return 0
    fi
    local ref_count=${#cfg_vals[@]}
    local f_ref=""
    if [[ "$ref_count" -eq 1 ]]; then
        f_ref=${cfg_vals[0]}
    fi

    if [[ "$owner_count" -eq 0 && "$token_count" -eq 0 && "$ref_count" -eq 0 ]]; then
        br_owner_state="unowned"
        br_owner_reason="no owner record"
        return 0
    fi
    if [[ "$owner_count" -ne 1 || "$token_count" -ne 1 || "$ref_count" -ne 1 ]]; then
        br_owner_state="ambiguous"
        br_owner_reason="incomplete or duplicate branch owner record"
        return 0
    fi
    if ! validate_owner_label "$f_owner"; then
        br_owner_state="ambiguous"
        br_owner_reason="invalid branch owner label"
        return 0
    fi
    if ! is_valid_oid "$f_token"; then
        br_owner_state="ambiguous"
        br_owner_reason="invalid branch owner token"
        return 0
    fi
    if [[ "$f_ref" != "refs/heads/$branch" ]]; then
        br_owner_state="ambiguous"
        br_owner_reason="branch owner ref mismatch (branch may have been renamed)"
        return 0
    fi

    if [[ -e "$common_git_dir/cleanup-revoked-$f_token" || -L "$common_git_dir/cleanup-revoked-$f_token" ]]; then
        br_owner_state="unowned"
        br_owner_reason="revoked cleanup token"
        return 0
    fi

    br_owner_state="owned"
    br_owner_label=$f_owner
    br_owner_token=$f_token
    br_owner_reason=""
    return 0
}

# Atomically write a worktree owner record.
write_worktree_owner() {
    local wt_gitdir=$1
    local wt_id=$2
    local wt_canon=$3
    local label=$4
    local token=""
    token=$(generate_token)
    local wt_hash=""
    wt_hash=$(hash_string "$wt_canon")
    local tmp_file=""
    tmp_file=$(mktemp "$wt_gitdir/.cleanup-branches.owner.tmp.XXXXXX") || return 1
    if ! {
        printf 'version=1\n'
        printf 'owner=%s\n' "$label"
        printf 'token=%s\n' "$token"
        printf 'gitdir_id=%s\n' "$wt_id"
        printf 'worktree_hash=%s\n' "$wt_hash"
    } >"$tmp_file"; then
        rm -f "$tmp_file"
        return 1
    fi
    if ! mv -f "$tmp_file" "$wt_gitdir/cleanup-branches.owner"; then
        rm -f "$tmp_file"
        return 1
    fi
    return 0
}

# Write repo-local branch owner record.
write_branch_owner() {
    local branch=$1
    local label=$2
    local token=""
    token=$(generate_token)
    git config --file "$repo_config_file" --replace-all "branch.$branch.cleanupOwner" "$label" </dev/null || return 1
    git config --file "$repo_config_file" --replace-all "branch.$branch.cleanupToken" "$token" </dev/null || return 1
    git config --file "$repo_config_file" --replace-all "branch.$branch.cleanupRef" "refs/heads/$branch" </dev/null || return 1
    return 0
}

# Revoke before touching config. A failed write (including config.lock)
# leaves the token unusable even if someone independently recreates the ref.
# A fresh explicit claim gets a new token.
revoke_branch_owner() {
    local branch=$1 token=$2 key
    local marker="$common_git_dir/cleanup-revoked-$token"
    mkdir "$marker" || return 1
    git config --file "$repo_config_file" --unset-all "branch.$branch.cleanupToken" "^$token$" </dev/null || return 1
    for key in cleanupOwner cleanupRef; do
        git config --file "$repo_config_file" --unset-all "branch.$branch.$key" </dev/null || return 1
    done
    read_branch_owner "$branch"
    [[ "$br_owner_state" == unowned && "$br_owner_reason" == "no owner record" ]] || return 1
    rmdir "$marker"
}

# Git matches descendants of a ref prefix too. Only the exact full name
# identifies the requested branch, both at claim and at deletion time.
inspect_branch_ref() {
    local full="refs/heads/$1" out="$inventory_dir/branch-ref" name end
    local format='%(refname)%1f%(objectname)%1f%(objecttype)%1f%(symref)%1fEND'
    git for-each-ref --format "$format" "$full" </dev/null >"$out" || return 1
    IFS=$'\037' read -r name ref_oid ref_type ref_sym end <"$out" || return 1
    [[ "$name" == "$full" && "$end" == END ]]
}

# Handle --claim-worktree and --claim-branch mode.
if [[ "$claim_mode" -eq 1 ]]; then
    claim_owner=${owner_arg:-$owner_label_default}
    load_live_worktrees || exit 1

    for target_wt in ${claim_worktrees[@]+"${claim_worktrees[@]}"}; do
        if [[ -L "$target_wt" || ! -d "$target_wt" ]]; then
            echo "cleanup-branches: cannot claim missing or non-directory worktree: $target_wt" >&2
            exit 1
        fi
        target_canon=$(canonical_path "$target_wt") || {
            echo "cleanup-branches: cannot resolve worktree path: $target_wt" >&2
            exit 1
        }
        target_canon=${target_canon%$'\001'}

        matched_idx=-1
        for ((i = 0; i < ${#live_wt_paths[@]}; i++)); do
            if [[ "${live_wt_canon_paths[i]}" == "$target_canon" ]]; then
                matched_idx=$i
                break
            fi
        done
        if [[ "$matched_idx" -lt 0 ]]; then
            echo "cleanup-branches: path is not a registered worktree: $target_wt" >&2
            exit 1
        fi
        if [[ "$target_canon" == "$invoking_path" ]]; then
            echo "cleanup-branches: refusing to claim invoking worktree: $target_wt" >&2
            exit 1
        fi
        if [[ "$matched_idx" -eq 0 || "$target_canon" == "$primary_canon" ]]; then
            echo "cleanup-branches: refusing to claim primary worktree: $target_wt" >&2
            exit 1
        fi
        if [[ "${live_wt_gd_status[matched_idx]}" != "ok" ]]; then
            echo "cleanup-branches: refusing to claim ambiguous or missing worktree: $target_wt" >&2
            exit 1
        fi
        if [[ "${live_wt_locked[matched_idx]}" -eq 1 ]]; then
            echo "cleanup-branches: refusing to claim locked worktree: $target_wt" >&2
            exit 1
        fi
        if [[ -n "${live_wt_branches[matched_idx]}" ]] && is_protected_branch "${live_wt_branches[matched_idx]}"; then
            echo "cleanup-branches: refusing to claim worktree on protected branch ${live_wt_branches[matched_idx]}: $target_wt" >&2
            exit 1
        fi
        if ! is_valid_oid "${live_wt_heads[matched_idx]}"; then
            echo "cleanup-branches: refusing to claim worktree without a valid commit HEAD: $target_wt" >&2
            exit 1
        fi

        if ! write_worktree_owner "${live_wt_gitdirs[matched_idx]}" "${live_wt_ids[matched_idx]}" "$target_canon" "$claim_owner"; then
            echo "cleanup-branches: failed to write worktree owner record: $target_wt" >&2
            exit 1
        fi
        echo "Claimed worktree: $target_canon (owner: $claim_owner)"
    done

    for target_br in ${claim_branches[@]+"${claim_branches[@]}"}; do
        if is_protected_branch "$target_br"; then
            echo "cleanup-branches: refusing to claim protected branch: $target_br" >&2
            exit 1
        fi
        if ! git check-ref-format "refs/heads/$target_br" </dev/null >/dev/null 2>&1; then
            echo "cleanup-branches: invalid branch name: $target_br" >&2
            exit 1
        fi
        if ! inspect_branch_ref "$target_br"; then
            echo "cleanup-branches: branch does not exist or cannot be inspected: $target_br" >&2
            exit 1
        fi
        if [[ -n "$ref_sym" || "$ref_type" != "commit" ]] || ! is_valid_oid "$ref_oid"; then
            echo "cleanup-branches: refusing to claim non-commit or symbolic branch: $target_br" >&2
            exit 1
        fi
        if ! write_branch_owner "$target_br" "$claim_owner"; then
            echo "cleanup-branches: failed to write branch owner record: $target_br" >&2
            exit 1
        fi
        echo "Claimed branch: $target_br (owner: $claim_owner)"
    done
    exit 0
fi

# Load live branches into live_br_* arrays.
load_live_branches() {
    local out_file="$inventory_dir/br-live"
    if ! git for-each-ref --format '%(refname:lstrip=2)%1f%(objectname)%1f%(objecttype)%1f%(symref)%1fEND' refs/heads/ </dev/null >"$out_file"; then
        echo "cleanup-branches: failed to enumerate branches" >&2
        return 1
    fi
    live_br_names=()
    live_br_oids=()
    live_br_types=()
    live_br_symrefs=()

    local b_name="" b_oid="" b_type="" b_sym="" b_end=""
    while IFS=$'\037' read -r b_name b_oid b_type b_sym b_end; do
        [[ -n "$b_name" && "$b_end" == "END" ]] || continue
        live_br_names+=("$b_name")
        live_br_oids+=("$b_oid")
        live_br_types+=("$b_type")
        live_br_symrefs+=("$b_sym")
    done <"$out_file"
    return 0
}

# Build a fresh pinned plan from live repository state.
# Populates plan_wt_*, plan_br_*, kept_wt_*, and kept_br_* arrays.
build_fresh_plan() {
    load_live_worktrees || return 1
    load_live_branches || return 1

    plan_wt_paths=()
    plan_wt_path_hashes=()
    plan_wt_gitdirs=()
    plan_wt_ids=()
    plan_wt_heads=()
    plan_wt_branches=()
    plan_wt_owners=()
    plan_wt_tokens=()
    plan_wt_owner_hashes=()
    plan_wt_patch_hashes=()
    plan_kept_wt_paths=()
    plan_kept_wt_reasons=()

    plan_br_names=()
    plan_br_oids=()
    plan_br_owners=()
    plan_br_tokens=()

    kept_wt_paths=()
    kept_wt_branches=()
    kept_wt_reasons=()
    kept_wt_is_issue=()

    kept_br_names=()
    kept_br_reasons=()
    kept_br_is_issue=()

    local exempt_branches=()
    local kept_checked_out_branches=()
    local all_checked_out_branches=()

    local i=0 j=0
    for ((i = 0; i < ${#live_wt_paths[@]}; i++)); do
        if [[ -n "${live_wt_branches[i]}" ]]; then
            all_checked_out_branches+=("${live_wt_branches[i]}")
        fi
        if [[ -n "${live_wt_rebase_branches[i]}" ]]; then
            all_checked_out_branches+=("${live_wt_rebase_branches[i]}")
        fi
    done

    for ((i = 0; i < ${#live_wt_paths[@]}; i++)); do
        local wt_path=${live_wt_paths[i]}
        local wt_canon=${live_wt_canon_paths[i]}
        local wt_head=${live_wt_heads[i]}
        local wt_branch_ref=${live_wt_branch_refs[i]}
        local wt_branch=${live_wt_branches[i]}
        local wt_detached=${live_wt_detached[i]}
        local wt_bare=${live_wt_bare[i]}
        local wt_locked=${live_wt_locked[i]}
        local wt_prunable=${live_wt_prunable[i]}
        local wt_gitdir=${live_wt_gitdirs[i]}
        local wt_id=${live_wt_ids[i]}
        local wt_gd_status=${live_wt_gd_status[i]}
        local wt_rebase_branch=${live_wt_rebase_branches[i]}
        local wt_in_rebase=${live_wt_in_rebase[i]}

        # Exempt: primary worktree, invoking worktree, bare repo, or protected branch.
        if [[ "$i" -eq 0 || "$wt_bare" -eq 1 || "$wt_canon" == "$primary_canon" || "$wt_canon" == "$invoking_path" ]]; then
            if [[ -n "$wt_branch" ]]; then
                exempt_branches+=("$wt_branch")
            fi
            if [[ -n "$wt_rebase_branch" ]]; then
                exempt_branches+=("$wt_rebase_branch")
            fi
            continue
        fi
        if [[ -n "$wt_branch" ]] && is_protected_branch "$wt_branch"; then
            continue
        fi

        # Missing / unreachable registration: NEVER prune, ALWAYS keep and report as issue.
        if [[ "$wt_gd_status" == "missing" || ! -e "$wt_path" || "$wt_prunable" -eq 1 ]]; then
            local m_reason="MISSING"
            if [[ "$wt_locked" -eq 1 ]]; then
                m_reason="MISSING, LOCKED"
            fi
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("$m_reason")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi

        # Locked worktree: keep and report.
        if [[ "$wt_locked" -eq 1 ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("LOCKED")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi

        # Ambiguous registration or HEAD/branch state.
        if [[ "$wt_gd_status" != "ok" ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("AMBIGUOUS: worktree registration could not be verified")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi
        if [[ -n "$wt_branch_ref" && -z "$wt_branch" ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch_ref")
            kept_wt_reasons+=("AMBIGUOUS: non-heads branch ref")
            kept_wt_is_issue+=(1)
            continue
        fi
        if [[ ( "$wt_detached" -eq 1 && -n "$wt_branch_ref" ) || ( "$wt_detached" -eq 0 && -z "$wt_branch_ref" ) ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("AMBIGUOUS: indeterminate HEAD attachment")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi
        if ! is_valid_oid "$wt_head"; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("AMBIGUOUS: unborn or invalid HEAD")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi
        local live_head_verify=""
        if ! live_head_verify=$(git -C "$wt_canon" rev-parse --verify -q 'HEAD^{commit}' </dev/null 2>/dev/null) || [[ "$live_head_verify" != "$wt_head" ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("UNREADABLE: HEAD commit verification failed")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi

        # Ownership check (STD-03 R29).
        read_worktree_owner "$wt_gitdir" "$wt_id" "$wt_canon"
        if [[ "$wt_owner_state" == "unowned" ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("UNOWNED")
            kept_wt_is_issue+=(0)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi
        if [[ "$wt_owner_state" != "owned" ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("AMBIGUOUS: $wt_owner_reason")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi

        # In-progress rebase: HEAD is detached but the branch named by the
        # rebase state is still in use; removing the worktree would lose it.
        if [[ "$wt_in_rebase" -eq 1 ]]; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("REBASE: in-progress rebase in retained worktree")
            kept_wt_is_issue+=(1)
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            if [[ -n "$wt_rebase_branch" ]]; then
                kept_checked_out_branches+=("$wt_rebase_branch")
            fi
            continue
        fi

        # If checked out on a branch, verify branch ownership agrees, is not
        # checked out in multiple worktrees, and matches HEAD.
        if [[ -n "$wt_branch" ]]; then
            local wt_co_count=0
            local wt_co=""
            for wt_co in ${all_checked_out_branches[@]+"${all_checked_out_branches[@]}"}; do
                if [[ "$wt_branch" == "$wt_co" ]]; then
                    wt_co_count=$((wt_co_count + 1))
                fi
            done
            if [[ "$wt_co_count" -gt 1 ]]; then
                kept_wt_paths+=("$wt_path")
                kept_wt_branches+=("$wt_branch")
                kept_wt_reasons+=("AMBIGUOUS: branch '$wt_branch' is checked out in multiple worktrees")
                kept_wt_is_issue+=(1)
                kept_checked_out_branches+=("$wt_branch")
                continue
            fi
            read_branch_owner "$wt_branch"
            if [[ "$br_owner_state" != "owned" ]]; then
                kept_wt_paths+=("$wt_path")
                kept_wt_branches+=("$wt_branch")
                kept_wt_reasons+=("AMBIGUOUS: owned worktree checked out on $br_owner_state branch ($br_owner_reason)")
                kept_wt_is_issue+=(1)
                kept_checked_out_branches+=("$wt_branch")
                continue
            fi
            if [[ "$br_owner_label" != "$wt_owner_label" ]]; then
                kept_wt_paths+=("$wt_path")
                kept_wt_branches+=("$wt_branch")
                kept_wt_reasons+=("AMBIGUOUS: worktree owner '$wt_owner_label' differs from branch owner '$br_owner_label'")
                kept_wt_is_issue+=(1)
                kept_checked_out_branches+=("$wt_branch")
                continue
            fi
            local ref_head_verify=""
            if ! ref_head_verify=$(git rev-parse --verify -q "refs/heads/$wt_branch^{commit}" </dev/null 2>/dev/null) || [[ "$ref_head_verify" != "$wt_head" ]]; then
                kept_wt_paths+=("$wt_path")
                kept_wt_branches+=("$wt_branch")
                kept_wt_reasons+=("AMBIGUOUS: worktree HEAD disagrees with refs/heads/$wt_branch")
                kept_wt_is_issue+=(1)
                kept_checked_out_branches+=("$wt_branch")
                continue
            fi
        fi

        if ! capture_worktree_files "$wt_canon" "$wt_head"; then
            kept_wt_paths+=("$wt_path")
            kept_wt_branches+=("$wt_branch")
            kept_wt_reasons+=("$worktree_keep_reason")
            kept_wt_is_issue+=(1)
            plan_kept_wt_paths+=("$wt_path")
            plan_kept_wt_reasons+=("$worktree_keep_reason")
            if [[ -n "$wt_branch" ]]; then
                kept_checked_out_branches+=("$wt_branch")
            fi
            continue
        fi

        local wt_path_hash=""
        wt_path_hash=$(hash_string "$wt_canon")
        plan_wt_paths+=("$wt_canon")
        plan_wt_path_hashes+=("$wt_path_hash")
        plan_wt_gitdirs+=("$wt_gitdir")
        plan_wt_ids+=("$wt_id")
        plan_wt_heads+=("$wt_head")
        plan_wt_branches+=("$wt_branch")
        plan_wt_owners+=("$wt_owner_label")
        plan_wt_tokens+=("$wt_owner_token")
        plan_wt_owner_hashes+=("$wt_owner_hash")
        plan_wt_patch_hashes+=("$worktree_patch_hash")
    done

    # Classify local branches.
    for ((i = 0; i < ${#live_br_names[@]}; i++)); do
        local branch=${live_br_names[i]}
        local b_oid=${live_br_oids[i]}
        local b_type=${live_br_types[i]}
        local b_sym=${live_br_symrefs[i]}

        if is_protected_branch "$branch"; then
            continue
        fi
        local is_exempt=0
        for kept_ex in ${exempt_branches[@]+"${exempt_branches[@]}"}; do
            if [[ "$branch" == "$kept_ex" ]]; then
                is_exempt=1
                break
            fi
        done
        if [[ "$is_exempt" -eq 1 ]]; then
            continue
        fi

        if [[ -n "$b_sym" || "$b_type" != "commit" ]] || ! is_valid_oid "$b_oid"; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("AMBIGUOUS: symbolic or non-commit branch ref")
            kept_br_is_issue+=(1)
            continue
        fi

        # Count how many worktrees have this branch checked out.
        local co_count=0
        for co in ${all_checked_out_branches[@]+"${all_checked_out_branches[@]}"}; do
            if [[ "$branch" == "$co" ]]; then
                co_count=$((co_count + 1))
            fi
        done
        if [[ "$co_count" -gt 1 ]]; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("AMBIGUOUS: checked out in multiple worktrees")
            kept_br_is_issue+=(1)
            continue
        fi

        read_branch_owner "$branch"
        if [[ "$br_owner_state" == "unowned" ]]; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("UNOWNED")
            kept_br_is_issue+=(0)
            continue
        fi
        if [[ "$br_owner_state" != "owned" ]]; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("AMBIGUOUS: $br_owner_reason")
            kept_br_is_issue+=(1)
            continue
        fi

        local in_kept_wt=0
        for kco in ${kept_checked_out_branches[@]+"${kept_checked_out_branches[@]}"}; do
            if [[ "$branch" == "$kco" ]]; then
                in_kept_wt=1
                break
            fi
        done
        if [[ "$in_kept_wt" -eq 1 ]]; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("CHECKED_OUT: checked out in kept worktree")
            kept_br_is_issue+=(0)
            continue
        fi

        # Porcelain reports a rebasing worktree as detached, so scan the
        # rebase head-names directly: that branch is still in use.
        local in_rebase_wt=""
        local rebase_unknown=0
        for ((j = 0; j < ${#live_wt_paths[@]}; j++)); do
            if [[ "${live_wt_rebase_branches[j]}" == "$branch" ]]; then
                in_rebase_wt=${live_wt_paths[j]}
                break
            fi
            if [[ "${live_wt_rebase_unknown[j]}" -eq 1 ]]; then
                rebase_unknown=1
            fi
        done
        if [[ -n "$in_rebase_wt" ]]; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("CHECKED_OUT: in use by in-progress rebase in retained worktree $in_rebase_wt")
            kept_br_is_issue+=(0)
            continue
        fi
        if [[ "$rebase_unknown" -eq 1 ]]; then
            kept_br_names+=("$branch")
            kept_br_reasons+=("AMBIGUOUS: a worktree's rebase state cannot be determined")
            kept_br_is_issue+=(1)
            continue
        fi

        plan_br_names+=("$branch")
        plan_br_oids+=("$b_oid")
        plan_br_owners+=("$br_owner_label")
        plan_br_tokens+=("$br_owner_token")
    done
    return 0
}

# Atomically write the pinned plan, including informational file-related keeps.
plan_header=cleanup-branches-plan-v2
write_plan_file() {
    local dest=$1
    local dest_dir=""
    dest_dir=$(dirname "$dest")
    if [[ ! -d "$dest_dir" ]]; then
        echo "cleanup-branches: plan directory does not exist: $dest_dir" >&2
        return 1
    fi
    # A validated plan can be replaced by unrelated data at any time; there is
    # no portable conditional rename to protect it. Require a fresh path.
    if [[ -e "$dest" || -L "$dest" ]]; then
        echo "cleanup-branches: plan destination already exists: $dest" >&2
        return 1
    fi
    local tmp_plan=""
    tmp_plan=$(mktemp "$dest_dir/.cleanup-branches-plan.tmp.XXXXXX") || return 1
    {
        printf '%s\n' "$plan_header"
        printf 'repo_common_dir_hash=%s\n' "$repo_common_dir_hash"
        local i=0
        for ((i = 0; i < ${#plan_wt_paths[@]}; i++)); do
            printf 'wt %s %s %s %s %s %s %s %s %s %s\n' \
                "$(oct_encode "${plan_wt_paths[i]}")" \
                "${plan_wt_path_hashes[i]}" \
                "$(oct_encode "${plan_wt_gitdirs[i]}")" \
                "$(oct_encode "${plan_wt_ids[i]}")" \
                "${plan_wt_heads[i]}" \
                "$(oct_encode "${plan_wt_branches[i]}")" \
                "${plan_wt_owners[i]}" \
                "${plan_wt_tokens[i]}" \
                "${plan_wt_owner_hashes[i]}" \
                "${plan_wt_patch_hashes[i]}"
        done
        for ((i = 0; i < ${#plan_kept_wt_paths[@]}; i++)); do
            printf 'keep-wt %s %s\n' \
                "$(oct_encode "${plan_kept_wt_paths[i]}")" \
                "$(oct_encode "${plan_kept_wt_reasons[i]}")"
        done
        for ((i = 0; i < ${#plan_br_names[@]}; i++)); do
            printf 'br %s %s %s %s\n' \
                "$(oct_encode "${plan_br_names[i]}")" \
                "${plan_br_oids[i]}" \
                "${plan_br_owners[i]}" \
                "${plan_br_tokens[i]}"
        done
        printf 'end\n'
    } >"$tmp_plan" || {
        rm -f "$tmp_plan"
        return 1
    }
    # link(2) publishes the complete file only if the destination is absent.
    # Invoke it directly: ln's directory-operand behavior could create a link
    # inside a directory that appeared at the destination during publication.
    if ! perl -e 'link($ARGV[0], $ARGV[1]) or exit 1' "$tmp_plan" "$dest"; then
        echo "cleanup-branches: could not publish plan at absent destination: $dest" >&2
        rm -f "$tmp_plan"
        return 1
    fi
    rm -f "$tmp_plan"
    return 0
}

# Parse and strictly validate a pinned plan file into plan_wt_* and plan_br_*.
load_plan_file() {
    local src=$1
    if [[ ! -f "$src" || ! -r "$src" ]]; then
        echo "cleanup-branches: plan file is not a readable regular file: $src" >&2
        return 1
    fi

    plan_wt_paths=()
    plan_wt_path_hashes=()
    plan_wt_gitdirs=()
    plan_wt_ids=()
    plan_wt_heads=()
    plan_wt_branches=()
    plan_wt_owners=()
    plan_wt_tokens=()
    plan_wt_owner_hashes=()
    plan_wt_patch_hashes=()
    plan_kept_wt_paths=()
    plan_kept_wt_reasons=()

    plan_br_names=()
    plan_br_oids=()
    plan_br_owners=()
    plan_br_tokens=()

    local line=""
    local line_no=0
    local saw_header=0
    local saw_repo_hash=0
    local saw_end=0
    # Bash read skips NULs and can leave a partial final line at EOF.
    # Account for every byte, including each required line terminator.
    local LC_ALL=C
    local size consumed=0
    size=$(wc -c <"$src") || return 1
    while IFS= read -r line; do
        consumed=$((consumed + ${#line} + 1))
        line_no=$((line_no + 1))
        if [[ "$saw_end" -eq 1 ]]; then
            echo "cleanup-branches: plan file has trailing content after end (line $line_no): $src" >&2
            return 1
        fi
        if [[ "$line_no" -eq 1 ]]; then
            if [[ "$line" == "cleanup-branches-plan-v1" ]]; then
                echo "cleanup-branches: plan has no file fingerprints; write a new plan at a fresh path: $src" >&2
                return 1
            fi
            if [[ "$line" != "$plan_header" ]]; then
                echo "cleanup-branches: invalid or unsupported plan header: $src" >&2
                return 1
            fi
            saw_header=1
            continue
        fi
        if [[ "$line_no" -eq 2 ]]; then
            case "$line" in
                repo_common_dir_hash=*)
                    local p_repo_hash=${line#repo_common_dir_hash=}
                    if [[ "$p_repo_hash" != "$repo_common_dir_hash" ]]; then
                        echo "cleanup-branches: plan belongs to a different repository: $src" >&2
                        return 1
                    fi
                    saw_repo_hash=1
                    ;;
                *)
                    echo "cleanup-branches: plan missing repo_common_dir_hash: $src" >&2
                    return 1
                    ;;
            esac
            continue
        fi
        if [[ "$line" == "end" ]]; then
            saw_end=1
            continue
        fi

        local rec_kind="" f2="" f3="" f4="" f5="" f6="" f7="" f8="" f9="" f10="" f11="" f_extra=""
        IFS=' ' read -r rec_kind f2 f3 f4 f5 f6 f7 f8 f9 f10 f11 f_extra <<< "$line"
        if [[ -z "$rec_kind" ]]; then
            echo "cleanup-branches: blank line in plan file (line $line_no): $src" >&2
            return 1
        fi
        case "$rec_kind" in
            wt)
                if [[ -z "$f11" || -n "$f_extra" ]]; then
                    echo "cleanup-branches: malformed wt record in plan (line $line_no): $src" >&2
                    return 1
                fi
                local d_path="" d_gitdir="" d_id="" d_branch=""
                d_path=$(oct_decode "$f2") || { echo "cleanup-branches: invalid wt path encoding (line $line_no)" >&2; return 1; }
                d_path=${d_path%$'\001'}
                d_gitdir=$(oct_decode "$f4") || { echo "cleanup-branches: invalid wt gitdir encoding (line $line_no)" >&2; return 1; }
                d_gitdir=${d_gitdir%$'\001'}
                d_id=$(oct_decode "$f5") || { echo "cleanup-branches: invalid wt id encoding (line $line_no)" >&2; return 1; }
                d_id=${d_id%$'\001'}
                d_branch=$(oct_decode "$f7") || { echo "cleanup-branches: invalid wt branch encoding (line $line_no)" >&2; return 1; }
                d_branch=${d_branch%$'\001'}
                if [[ -z "$d_path" || -z "$d_gitdir" || -z "$d_id" ]]; then
                    echo "cleanup-branches: empty required wt field in plan (line $line_no)" >&2
                    return 1
                fi
                if ! is_valid_oid "$f3" || ! is_valid_oid "$f6" || ! is_valid_oid "$f9" ||
                    ! is_valid_oid "$f10" || ! is_valid_oid "$f11"; then
                    echo "cleanup-branches: invalid OID/hash in wt plan record (line $line_no)" >&2
                    return 1
                fi
                if ! validate_owner_label "$f8"; then
                    echo "cleanup-branches: invalid owner in wt plan record (line $line_no)" >&2
                    return 1
                fi
                plan_wt_paths+=("$d_path")
                plan_wt_path_hashes+=("$f3")
                plan_wt_gitdirs+=("$d_gitdir")
                plan_wt_ids+=("$d_id")
                plan_wt_heads+=("$f6")
                plan_wt_branches+=("$d_branch")
                plan_wt_owners+=("$f8")
                plan_wt_tokens+=("$f9")
                plan_wt_owner_hashes+=("$f10")
                plan_wt_patch_hashes+=("$f11")
                ;;
            keep-wt)
                local kept_path="" kept_reason=""
                if [[ -n "$f4" ]] || ! kept_path=$(oct_decode "$f2") || ! kept_reason=$(oct_decode "$f3") ||
                    [[ "$kept_path" == $'\001' || "$kept_reason" == $'\001' ]]; then
                    echo "cleanup-branches: malformed keep-wt record in plan (line $line_no): $src" >&2
                    return 1
                fi
                # Keep the suffix removal separate from array append. Bash 3.2
                # mis-expands this pattern when nested inside an array assignment.
                kept_path=${kept_path%$'\001'}
                kept_reason=${kept_reason%$'\001'}
                plan_kept_wt_paths+=("$kept_path")
                plan_kept_wt_reasons+=("$kept_reason")
                ;;
            br)
                if [[ -z "$f5" || -n "$f6" ]]; then
                    echo "cleanup-branches: malformed br record in plan (line $line_no): $src" >&2
                    return 1
                fi
                local d_br=""
                d_br=$(oct_decode "$f2") || { echo "cleanup-branches: invalid br encoding (line $line_no)" >&2; return 1; }
                d_br=${d_br%$'\001'}
                if [[ -z "$d_br" ]] || ! is_valid_oid "$f3" || ! validate_owner_label "$f4" || ! is_valid_oid "$f5"; then
                    echo "cleanup-branches: invalid br plan record (line $line_no)" >&2
                    return 1
                fi
                plan_br_names+=("$d_br")
                plan_br_oids+=("$f3")
                plan_br_owners+=("$f4")
                plan_br_tokens+=("$f5")
                ;;
            *)
                echo "cleanup-branches: unknown record type '$rec_kind' in plan (line $line_no): $src" >&2
                return 1
                ;;
        esac
    done <"$src"

    if [[ -n "$line" || "$consumed" -ne "$size" ]]; then
        echo "cleanup-branches: unterminated or binary content in plan: $src" >&2
        return 1
    fi
    if [[ "$saw_header" -ne 1 || "$saw_repo_hash" -ne 1 || "$saw_end" -ne 1 ]]; then
        echo "cleanup-branches: truncated or incomplete plan file: $src" >&2
        return 1
    fi
    return 0
}

# Verify a single planned worktree against current live state.
# Sets verify_err (empty if fresh), verify_live_canon, and captures the patch.
verify_planned_worktree() {
    local planned=$1
    local p_path=${plan_wt_paths[planned]}
    local p_path_hash=${plan_wt_path_hashes[planned]}
    local p_gitdir=${plan_wt_gitdirs[planned]}
    local p_id=${plan_wt_ids[planned]}
    local p_head=${plan_wt_heads[planned]}
    local p_branch=${plan_wt_branches[planned]}
    local p_owner=${plan_wt_owners[planned]}
    local p_token=${plan_wt_tokens[planned]}
    local p_owner_hash=${plan_wt_owner_hashes[planned]}
    verify_err=""
    verify_live_canon=""

    load_live_worktrees || {
        verify_err="failed to re-enumerate worktrees"
        return 1
    }

    local match_idx=-1
    local i=0
    for ((i = 0; i < ${#live_wt_paths[@]}; i++)); do
        if [[ "${live_wt_canon_paths[i]}" == "$p_path" || "${live_wt_paths[i]}" == "$p_path" ]]; then
            match_idx=$i
            break
        fi
    done

    if [[ "$match_idx" -lt 0 ]]; then
        verify_err="planned worktree no longer registered (changed or replaced)"
        return 1
    fi

    local l_path=${live_wt_paths[match_idx]}
    local l_canon=${live_wt_canon_paths[match_idx]}
    local l_head=${live_wt_heads[match_idx]}
    local l_branch=${live_wt_branches[match_idx]}
    local l_branch_ref=${live_wt_branch_refs[match_idx]}
    local l_detached=${live_wt_detached[match_idx]}
    local l_locked=${live_wt_locked[match_idx]}
    local l_prunable=${live_wt_prunable[match_idx]}
    local l_gitdir=${live_wt_gitdirs[match_idx]}
    local l_id=${live_wt_ids[match_idx]}
    local l_gd_status=${live_wt_gd_status[match_idx]}

    if [[ "$l_gd_status" == "missing" || ! -e "$l_path" || "$l_prunable" -eq 1 ]]; then
        verify_err="planned worktree became missing"
        return 1
    fi
    if [[ "$match_idx" -eq 0 || "$l_canon" == "$primary_canon" || "$l_canon" == "$invoking_path" ]]; then
        verify_err="planned worktree is now primary or invoking checkout (newly protected)"
        return 1
    fi
    if [[ -n "$l_branch" ]] && is_protected_branch "$l_branch"; then
        verify_err="planned worktree switched to protected branch '$l_branch' (newly protected)"
        return 1
    fi
    if [[ "$l_locked" -eq 1 ]]; then
        verify_err="planned worktree is now locked (newly protected)"
        return 1
    fi
    if [[ "${live_wt_in_rebase[match_idx]}" -eq 1 ]]; then
        verify_err="planned worktree has an in-progress rebase"
        return 1
    fi
    if [[ "$l_gd_status" != "ok" || -L "$l_path" ]]; then
        verify_err="planned worktree registration became ambiguous"
        return 1
    fi

    local l_path_hash=""
    l_path_hash=$(hash_string "$l_canon")
    if [[ "$l_path_hash" != "$p_path_hash" ]]; then
        verify_err="planned worktree canonical path changed"
        return 1
    fi
    if [[ "$l_gitdir" != "$p_gitdir" || "$l_id" != "$p_id" ]]; then
        verify_err="planned worktree admin registration replaced (expected $p_id, found $l_id)"
        return 1
    fi

    read_worktree_owner "$l_gitdir" "$l_id" "$l_canon"
    if [[ "$wt_owner_state" != "owned" ]]; then
        verify_err="planned worktree ownership changed ($wt_owner_state: $wt_owner_reason)"
        return 1
    fi
    if [[ "$wt_owner_label" != "$p_owner" || "$wt_owner_token" != "$p_token" || "$wt_owner_hash" != "$p_owner_hash" ]]; then
        verify_err="planned worktree owner record changed or replaced (stale plan)"
        return 1
    fi

    if [[ -z "$p_branch" ]]; then
        if [[ "$l_detached" -ne 1 || -n "$l_branch_ref" ]]; then
            verify_err="planned detached worktree switched to branch '${l_branch:-$l_branch_ref}'"
            return 1
        fi
    else
        if [[ "$l_detached" -ne 0 || "$l_branch_ref" != "refs/heads/$p_branch" || "$l_branch" != "$p_branch" ]]; then
            verify_err="planned worktree switched branch (expected $p_branch, found ${l_branch:-detached})"
            return 1
        fi
        local sym_head=""
        if ! sym_head=$(git -C "$l_canon" symbolic-ref -q HEAD </dev/null 2>/dev/null) || [[ "$sym_head" != "refs/heads/$p_branch" ]]; then
            verify_err="planned worktree symbolic HEAD changed"
            return 1
        fi
        read_branch_owner "$p_branch"
        if [[ "$br_owner_state" != "owned" || "$br_owner_label" != "$p_owner" ]]; then
            verify_err="checked-out branch ownership changed ($br_owner_state: $br_owner_reason)"
            return 1
        fi
        local ref_oid=""
        if ! ref_oid=$(git rev-parse --verify -q "refs/heads/$p_branch^{commit}" </dev/null 2>/dev/null) || [[ "$ref_oid" != "$p_head" ]]; then
            verify_err="checked-out branch moved (expected $p_head, found ${ref_oid:-missing})"
            return 1
        fi
    fi

    if [[ "$l_head" != "$p_head" ]]; then
        verify_err="planned worktree HEAD moved (expected $p_head, found $l_head)"
        return 1
    fi
    local live_commit=""
    if ! live_commit=$(git -C "$l_canon" rev-parse --verify -q 'HEAD^{commit}' </dev/null 2>/dev/null) || [[ "$live_commit" != "$p_head" ]]; then
        verify_err="planned worktree HEAD commit changed (expected $p_head, found ${live_commit:-unreadable})"
        return 1
    fi

    if ! capture_worktree_files "$l_canon" "$p_head"; then
        verify_err="planned worktree file state changed or cannot be verified ($worktree_keep_reason)"
        return 1
    fi
    if [[ "$worktree_patch_hash" != "${plan_wt_patch_hashes[planned]}" ]]; then
        verify_err="planned worktree file state changed since planning"
        return 1
    fi

    verify_live_canon=$l_canon
    return 0
}

# Verify a single planned branch against current live state.
# Optional 5th argument allow_planned_wt_path skips ONLY that worktree during
# dry-run plan validation (never set during --confirm).
# Sets verify_err (empty if fresh).
verify_planned_branch() {
    local p_branch=$1
    local p_oid=$2
    local p_owner=$3
    local p_token=$4
    local allow_wt=${5:-}
    verify_err=""

    if is_protected_branch "$p_branch"; then
        verify_err="protected branch cannot be deleted"
        return 1
    fi

    load_live_worktrees || {
        verify_err="failed to re-enumerate worktrees"
        return 1
    }
    local i=0
    for ((i = 0; i < ${#live_wt_paths[@]}; i++)); do
        if [[ "${live_wt_branches[i]}" == "$p_branch" ]]; then
            if [[ -n "$allow_wt" && ( "${live_wt_canon_paths[i]}" == "$allow_wt" || "${live_wt_paths[i]}" == "$allow_wt" ) ]]; then
                continue
            fi
            verify_err="branch is checked out in worktree ${live_wt_paths[i]}"
            return 1
        fi
        # A rebasing worktree is detached in porcelain, but its rebase
        # head-name still uses the branch. Never allow the planned-worktree
        # exception here: that worktree cannot be removed mid-rebase.
        if [[ "${live_wt_rebase_branches[i]}" == "$p_branch" ]]; then
            verify_err="branch is in use by in-progress rebase in worktree ${live_wt_paths[i]}"
            return 1
        fi
        if [[ "${live_wt_rebase_unknown[i]}" -eq 1 ]]; then
            verify_err="branch may be in use by in-progress rebase in worktree ${live_wt_paths[i]} (rebase state cannot be determined)"
            return 1
        fi
    done

    if ! inspect_branch_ref "$p_branch"; then
        verify_err="planned branch no longer exists or cannot be inspected"
        return 1
    fi
    if [[ -n "$ref_sym" || "$ref_type" != "commit" ]]; then
        verify_err="planned branch became symbolic or non-commit ref"
        return 1
    fi
    if [[ "$ref_oid" != "$p_oid" ]]; then
        verify_err="planned branch moved (expected $p_oid, found $ref_oid)"
        return 1
    fi

    read_branch_owner "$p_branch"
    if [[ "$br_owner_state" != "owned" ]]; then
        verify_err="planned branch ownership changed ($br_owner_state: $br_owner_reason)"
        return 1
    fi
    if [[ "$br_owner_label" != "$p_owner" || "$br_owner_token" != "$p_token" ]]; then
        verify_err="planned branch owner record changed or replaced (stale plan)"
        return 1
    fi
    return 0
}

# Preserve a unique (unmerged) commit under refs/cleanup-recovery/<stamp>/...
# Verified by read-back before returning success (STD-04 R19).
run_stamp="$(date -u +%Y%m%dT%H%M%SZ)-$$"
recovery_seq=0
saved_recovery_refs=()

preserve_unique_commit() {
    local kind=$1
    local label=$2
    local oid=$3

    if is_merged_commit "$oid"; then
        return 0
    fi

    local candidate=""
    if [[ "$kind" == "heads" ]]; then
        candidate="refs/cleanup-recovery/$run_stamp/heads/$label"
    else
        local safe_label=${label//[^A-Za-z0-9._-]/_}
        [[ -n "$safe_label" ]] || safe_label="detached"
        candidate="refs/cleanup-recovery/$run_stamp/detached/$safe_label"
    fi

    if ! git check-ref-format "$candidate" </dev/null >/dev/null 2>&1; then
        candidate="refs/cleanup-recovery/$run_stamp/$kind/$(hash_string "$label")"
    fi

    local target_ref=$candidate
    local attempt=0
    while git show-ref --verify --quiet "$target_ref" </dev/null 2>/dev/null; do
        attempt=$((attempt + 1))
        recovery_seq=$((recovery_seq + 1))
        target_ref="${candidate}-${recovery_seq}"
        if [[ "$attempt" -gt 100 ]]; then
            echo "cleanup-branches: unable to allocate unique recovery ref for $label ($oid)" >&2
            return 1
        fi
    done

    if ! git update-ref "$target_ref" "$oid" "$zero_oid" </dev/null; then
        echo "cleanup-branches: failed to create recovery ref $target_ref for $oid" >&2
        return 1
    fi

    local readback=""
    if ! readback=$(git rev-parse --verify -q "$target_ref^{commit}" </dev/null 2>/dev/null) || [[ "$readback" != "$oid" ]]; then
        echo "cleanup-branches: recovery ref read-back verification failed for $target_ref" >&2
        return 1
    fi

    saved_recovery_refs+=("$target_ref -> $oid")
    echo "Saved recovery ref: $target_ref -> $oid"
    return 0
}

# Print dry-run report from freshly built plan.
print_dry_run_report() {
    echo "Dry run (no changes made; pass --confirm to proceed):"
    echo "Worktrees to remove:"
    if [[ "${#plan_wt_paths[@]}" -eq 0 ]]; then
        echo "  (none)"
    else
        local i=0
        for ((i = 0; i < ${#plan_wt_paths[@]}; i++)); do
            local wt_path=${plan_wt_paths[i]}
            local branch=${plan_wt_branches[i]}
            local head_oid=${plan_wt_heads[i]}
            local marks=()

            if [[ "${plan_wt_patch_hashes[i]}" != "$empty_blob_oid" ]]; then
                marks+=("DIRTY")
            fi

            if ! is_merged_commit "$head_oid"; then
                marks+=("UNMERGED")
            fi
            if [[ "$branch" == orbit/* ]]; then
                marks+=("ORBIT")
            fi
            if [[ "${#marks[@]}" -eq 0 ]]; then
                marks+=("clean")
            fi

            local marks_str="" mark=""
            for mark in "${marks[@]}"; do
                if [[ -n "$marks_str" ]]; then
                    marks_str+=", $mark"
                else
                    marks_str=$mark
                fi
            done
            echo "  $wt_path  branch=${branch:-detached}  head=${head_oid:0:12}  owner=${plan_wt_owners[i]}  [$marks_str]"
        done
    fi

    echo "Worktrees kept:"
    if [[ "${#kept_wt_paths[@]}" -eq 0 ]]; then
        echo "  (none)"
    else
        local i=0
        for ((i = 0; i < ${#kept_wt_paths[@]}; i++)); do
            echo "  ${kept_wt_paths[i]}  branch=${kept_wt_branches[i]:-detached}  [${kept_wt_reasons[i]}]"
        done
    fi

    echo "Branches to remove:"
    if [[ "${#plan_br_names[@]}" -eq 0 ]]; then
        echo "  (none)"
    else
        local i=0
        for ((i = 0; i < ${#plan_br_names[@]}; i++)); do
            local branch=${plan_br_names[i]}
            local b_oid=${plan_br_oids[i]}
            local marks=()
            if ! is_merged_commit "$b_oid"; then
                marks+=("UNMERGED")
            fi
            if [[ "$branch" == orbit/* ]]; then
                marks+=("ORBIT")
            fi
            if [[ "${#marks[@]}" -eq 0 ]]; then
                marks+=("merged")
            fi
            local marks_str="" mark=""
            for mark in "${marks[@]}"; do
                if [[ -n "$marks_str" ]]; then
                    marks_str+=", $mark"
                else
                    marks_str=$mark
                fi
            done
            echo "  $branch  tip=${b_oid:0:12}  owner=${plan_br_owners[i]}  [$marks_str]"
        done
    fi

    echo "Branches kept:"
    if [[ "${#kept_br_names[@]}" -eq 0 ]]; then
        echo "  (none)"
    else
        local i=0
        for ((i = 0; i < ${#kept_br_names[@]}; i++)); do
            echo "  ${kept_br_names[i]}  [${kept_br_reasons[i]}]"
        done
    fi
}

# Mode: validate existing plan without deleting anything (--plan without --confirm).
if [[ "$confirm" -eq 0 && -n "$plan_path" ]]; then
    load_plan_file "$plan_path" || exit 1
    stale_count=0
    fresh_plan_wt=()
    echo "Validating plan (dry run; pass --confirm --plan to apply): $plan_path"
    echo "Planned worktrees:"
    if [[ "${#plan_wt_paths[@]}" -eq 0 ]]; then
        echo "  (none)"
    else
        for ((i = 0; i < ${#plan_wt_paths[@]}; i++)); do
            if verify_planned_worktree "$i"; then
                echo "  ${plan_wt_paths[i]}  [FRESH]"
                fresh_plan_wt[i]=1
            else
                echo "  ${plan_wt_paths[i]}  [STALE: $verify_err; keeping worktree]"
                fresh_plan_wt[i]=0
                stale_count=$((stale_count + 1))
            fi
        done
    fi
    if [[ "${#plan_kept_wt_paths[@]}" -gt 0 ]]; then
        echo "Worktrees kept when planning:"
        for ((i = 0; i < ${#plan_kept_wt_paths[@]}; i++)); do
            echo "  ${plan_kept_wt_paths[i]}  [${plan_kept_wt_reasons[i]}]"
        done
    fi
    echo "Planned branches:"
    if [[ "${#plan_br_names[@]}" -eq 0 ]]; then
        echo "  (none)"
    else
        for ((i = 0; i < ${#plan_br_names[@]}; i++)); do
            planned_wt_for_br=""
            for ((j = 0; j < ${#plan_wt_branches[@]}; j++)); do
                if [[ "${fresh_plan_wt[j]}" -eq 1 && "${plan_wt_branches[j]}" == "${plan_br_names[i]}" ]]; then
                    planned_wt_for_br=${plan_wt_paths[j]}
                    break
                fi
            done
            if verify_planned_branch \
                "${plan_br_names[i]}" \
                "${plan_br_oids[i]}" \
                "${plan_br_owners[i]}" \
                "${plan_br_tokens[i]}" \
                "$planned_wt_for_br"; then
                if [[ -n "$planned_wt_for_br" ]]; then
                    echo "  ${plan_br_names[i]}  [FRESH (awaiting planned worktree removal)]"
                else
                    echo "  ${plan_br_names[i]}  [FRESH]"
                fi
            else
                echo "  ${plan_br_names[i]}  [STALE: $verify_err]"
                stale_count=$((stale_count + 1))
            fi
        done
    fi
    if [[ "$stale_count" -ne 0 ]]; then
        echo "cleanup-branches: plan has $stale_count stale item(s)" >&2
        exit 1
    fi
    exit 0
fi

# Mode: dry run or --write-plan.
if [[ "$confirm" -eq 0 ]]; then
    build_fresh_plan || exit 1
    print_dry_run_report
    if [[ -n "$write_plan_path" ]]; then
        if ! write_plan_file "$write_plan_path"; then
            echo "cleanup-branches: failed to write plan: $write_plan_path" >&2
            exit 1
        fi
        echo "Wrote cleanup plan: $write_plan_path"
    fi
    exit 0
fi

# Mode: --confirm (either applying --plan <file> or executing a fresh pinned plan).
failures=0
failed_items=()

if [[ -n "$plan_path" ]]; then
    load_plan_file "$plan_path" || exit 1
    for ((i = 0; i < ${#plan_kept_wt_paths[@]}; i++)); do
        echo "cleanup-branches: keeping worktree (${plan_kept_wt_reasons[i]}): ${plan_kept_wt_paths[i]}" >&2
        failed_items+=("worktree (${plan_kept_wt_reasons[i]}): ${plan_kept_wt_paths[i]}")
        failures=$((failures + 1))
    done
else
    build_fresh_plan || exit 1
    if ! write_plan_file "$inventory_dir/auto.plan"; then
        echo "cleanup-branches: failed to materialize internal cleanup plan" >&2
        exit 1
    fi
    # Report kept items discovered during planning.
    for ((i = 0; i < ${#kept_wt_paths[@]}; i++)); do
        if [[ "${kept_wt_is_issue[i]}" -eq 1 ]]; then
            echo "cleanup-branches: keeping worktree (${kept_wt_reasons[i]}): ${kept_wt_paths[i]}" >&2
            failed_items+=("worktree (${kept_wt_reasons[i]}): ${kept_wt_paths[i]}")
            failures=$((failures + 1))
        else
            echo "Keeping worktree (${kept_wt_reasons[i]}): ${kept_wt_paths[i]}"
        fi
    done
    for ((i = 0; i < ${#kept_br_names[@]}; i++)); do
        if [[ "${kept_br_is_issue[i]}" -eq 1 ]]; then
            echo "cleanup-branches: keeping branch (${kept_br_reasons[i]}): ${kept_br_names[i]}" >&2
            failed_items+=("branch (${kept_br_reasons[i]}): ${kept_br_names[i]}")
            failures=$((failures + 1))
        else
            echo "Keeping branch (${kept_br_reasons[i]}): ${kept_br_names[i]}"
        fi
    done
    load_plan_file "$inventory_dir/auto.plan" || exit 1
fi

# Check the destination against the entire plan before removing anything.
for ((i = 0; i < ${#plan_wt_paths[@]}; i++)); do
    case "$common_git_dir/" in
        "${plan_wt_paths[i]}/"*)
            echo "cleanup-branches: recovery storage inside planned worktree; refusing cleanup" >&2
            exit 1
            ;;
    esac
done

echo "Removing owned worktrees..."

patch_dir=""
patch_idx=0
saved_patches=0

for ((i = 0; i < ${#plan_wt_paths[@]}; i++)); do
    p_path=${plan_wt_paths[i]}
    p_id=${plan_wt_ids[i]}
    p_head=${plan_wt_heads[i]}
    p_branch=${plan_wt_branches[i]}

    if ! verify_planned_worktree "$i"; then
        echo "cleanup-branches: $verify_err; keeping worktree: $p_path" >&2
        failed_items+=("worktree: $p_path")
        failures=$((failures + 1))
        continue
    fi
    wt_canon=$verify_live_canon

    if [[ -s "$worktree_patch" ]]; then
        if [[ -z "$patch_dir" ]]; then
            if ! patch_dir=$(mktemp -d "$common_git_dir/cleanup-branches-patches.XXXXXX"); then
                echo "cleanup-branches: failed to create patch directory; keeping dirty worktree: $wt_canon" >&2
                failed_items+=("worktree: $wt_canon")
                failures=$((failures + 1))
                continue
            fi
        fi
        patch_idx=$((patch_idx + 1))
        label=${p_branch:-detached}
        safe_label=${label//[^A-Za-z0-9._-]/_}
        patch_file="$patch_dir/$(printf '%03d' "$patch_idx")-${safe_label}.patch"
        if ! cp "$worktree_patch" "$patch_file" || ! cmp -s "$worktree_patch" "$patch_file"; then
            rm -f "$patch_file"
            echo "cleanup-branches: failed to save uncommitted changes; keeping dirty worktree: $wt_canon" >&2
            failed_items+=("worktree: $wt_canon")
            failures=$((failures + 1))
            continue
        fi
        saved_patches=$((saved_patches + 1))
        echo "Saved dirty worktree patch: $patch_file (worktree: $wt_canon, branch: $label)"
    fi

    # Preserve unique commits on detached checkouts before removing the worktree.
    if [[ -z "$p_branch" ]]; then
        if ! preserve_unique_commit "detached" "$p_id" "$p_head"; then
            echo "cleanup-branches: failed to preserve unique commit $p_head; keeping detached worktree: $wt_canon" >&2
            failed_items+=("worktree: $wt_canon")
            failures=$((failures + 1))
            continue
        fi
    fi

    # A patch saved earlier may no longer represent the worktree. Recheck the
    # pinned state and the saved copy after the final worktree inventory.
    if ! verify_planned_worktree "$i"; then
        echo "cleanup-branches: $verify_err before removal; keeping worktree: $p_path" >&2
        failed_items+=("worktree: $p_path")
        failures=$((failures + 1))
        continue
    fi

    remove_opts=()
    if [[ -s "$worktree_patch" ]]; then
        if ! cmp -s "$patch_file" "$worktree_patch"; then
            echo "cleanup-branches: recovery patch cannot be verified; keeping worktree: $wt_canon" >&2
            failed_items+=("worktree: $wt_canon")
            failures=$((failures + 1))
            continue
        fi
        remove_opts+=(--force)
    fi

    echo "Removing worktree: $wt_canon (branch: ${p_branch:-detached}, head: ${p_head:0:12})"
    if ! git worktree remove ${remove_opts[@]+"${remove_opts[@]}"} "$wt_canon" </dev/null; then
        echo "cleanup-branches: failed to remove worktree: $wt_canon" >&2
        failed_items+=("worktree: $wt_canon")
        failures=$((failures + 1))
    fi
done

echo "Removing owned branches..."

for ((i = 0; i < ${#plan_br_names[@]}; i++)); do
    p_branch=${plan_br_names[i]}
    p_oid=${plan_br_oids[i]}
    p_owner=${plan_br_owners[i]}
    p_token=${plan_br_tokens[i]}

    if ! verify_planned_branch "$p_branch" "$p_oid" "$p_owner" "$p_token"; then
        echo "cleanup-branches: $verify_err; keeping branch: $p_branch" >&2
        failed_items+=("branch: $p_branch")
        failures=$((failures + 1))
        continue
    fi

    if ! preserve_unique_commit "heads" "$p_branch" "$p_oid"; then
        echo "cleanup-branches: failed to preserve unique commit $p_oid; keeping branch: $p_branch" >&2
        failed_items+=("branch: $p_branch")
        failures=$((failures + 1))
        continue
    fi

    if ! revoke_branch_owner "$p_branch" "$p_token"; then
        echo "cleanup-branches: failed to clear ownership; keeping branch: $p_branch" >&2
        failed_items+=("branch: $p_branch")
        failures=$((failures + 1))
        continue
    fi

    echo "Deleting branch: $p_branch (tip: ${p_oid:0:12})"
    if ! git update-ref -d "refs/heads/$p_branch" "$p_oid" </dev/null; then
        echo "cleanup-branches: compare-and-set delete failed for branch at $p_oid (ref may have moved); keeping branch: $p_branch" >&2
        failed_items+=("branch: $p_branch")
        failures=$((failures + 1))
        continue
    fi
done

if [[ "$saved_patches" -gt 0 ]]; then
    echo "Dirty worktree patches saved in: $patch_dir"
elif [[ -n "$patch_dir" ]]; then
    rmdir "$patch_dir" 2>/dev/null || true
fi

if [[ "${#saved_recovery_refs[@]}" -gt 0 ]]; then
    echo "Unique commits preserved in recovery refs:"
    for rec in "${saved_recovery_refs[@]}"; do
        echo "  $rec"
    done
fi

if [[ "$failures" -ne 0 ]]; then
    echo "cleanup-branches: $failures item(s) kept or failed:" >&2
    for item in "${failed_items[@]}"; do
        echo "  $item" >&2
    done
    exit 1
fi

echo "Cleanup complete."
