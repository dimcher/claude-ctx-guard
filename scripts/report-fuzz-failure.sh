#!/usr/bin/env bash
# Opens one issue for nightly fuzz failures, or adds a comment to it if it is still open, with the
# seed and case count that replay the failure. Reads SEED, CASES and RUN_URL from the environment.
#
# Usage: report-fuzz-failure.sh <fuzz-log>

set -euo pipefail

log="$1"
title="Nightly fuzz: Python and Rust hooks disagree"

failed_cases() {
    grep -E '^(FAIL|ERROR):' "$log" | sed 's/ (payload=.*//' | head -20 || true
}

body() {
    printf 'Replay locally:\n\n```\nCTX_GUARD_FUZZ_SEED=%s CTX_GUARD_FUZZ_CASES=%s python3 -m unittest tests.test_rust_parity_fuzz\n```\n\nRun: %s\n\nFailed cases (first 20):\n\n```\n%s\n```\n' \
        "$SEED" "$CASES" "$RUN_URL" "$(failed_cases)"
}

open_issue() {
    gh issue list --state open --search "\"$title\" in:title" --json number --jq '.[0].number // empty'
}

existing="$(open_issue)"
if [ -n "$existing" ]; then
    body | gh issue comment "$existing" --body-file -
else
    body | gh issue create --title "$title" --body-file -
fi
