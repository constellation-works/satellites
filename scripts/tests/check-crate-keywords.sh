#!/bin/sh
set -eu

# When make invokes this as CARGO, provide metadata for the requested boundary.
if [ "${1-}" = metadata ]; then
	case "${CRATE_KEYWORDS_TEST_LENGTH-}" in
		20) keyword=abcdefghijklmnopqrst ;;
		21) keyword=abcdefghijklmnopqrstu ;;
		*) echo "unexpected CRATE_KEYWORDS_TEST_LENGTH" >&2; exit 2 ;;
	esac
	printf '{"packages":[{"name":"x","keywords":["%s"]}]}\n' "$keyword"
	exit 0
fi

repo_root=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
test_script="$repo_root/scripts/tests/check-crate-keywords.sh"

run_case() {
	length=$1
	expected_status=$2
	if output=$(make -C "$repo_root" --no-print-directory crate-keywords \
		"CARGO=$test_script" "CRATE_KEYWORDS_TEST_LENGTH=$length" 2>&1); then
		status=0
	else
		status=$?
	fi

	if [ "$status" -ne "$expected_status" ]; then
		printf 'expected make crate-keywords for length %s to exit %s, got %s:\n%s\n' \
			"$length" "$expected_status" "$status" "$output" >&2
		exit 1
	fi

	if [ "$length" -eq 21 ]; then
		expected='x keyword must be at most 20 characters: abcdefghijklmnopqrstu'
		case "$output" in
			*"$expected"*) ;;
			*) printf 'missing expected error message:\n%s\n' "$output" >&2; exit 1 ;;
		esac
	fi
}

run_case 20 0
run_case 21 2
printf 'crate-keywords boundary checks passed (20 accepted, 21 rejected)\n'
