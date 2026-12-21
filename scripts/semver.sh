#!/bin/sh
# Include every member by default. The only unpublished member joins the
# check automatically on publication. Fail closed on other HTTP responses.
set -eu
status=$(curl -sS --max-time 30 -o /dev/null -w '%{http_code}' \
    https://index.crates.io/cw/-s/cw-sandbox)
case "$status" in
    200) cargo semver-checks --workspace ;;
    404) cargo semver-checks --workspace --exclude cw-sandbox ;;
    *) echo "cw-sandbox index lookup failed (HTTP $status)" >&2; exit 1 ;;
esac
