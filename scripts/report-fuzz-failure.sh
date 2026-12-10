#!/usr/bin/env bash
# Reports a nightly fuzz failure in one issue, with the seed and case count that replay it.
# Reads SEED, CASES and RUN_URL from the environment.
#
# Usage: report-fuzz-failure.sh <fuzz-log>

set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
log="$1"
title="Nightly fuzz: Python and Rust hooks disagree"

failed_cases() {
    if [ ! -f "$log" ]; then
        echo "No fuzz log: the run stopped before the tests wrote one. See the run for the cause."
        return
    fi
    grep -E '^(FAIL|ERROR):' "$log" | sed 's/ (payload=.*//' | head -20 || true
}

body() {
    printf 'Replay locally:\n\n```\nCTX_GUARD_FUZZ_SEED=%s CTX_GUARD_FUZZ_CASES=%s python3 -m unittest tests.test_rust_parity_fuzz\n```\n\nRun: %s\n\nFailed cases (first 20):\n\n```\n%s\n```\n' \
        "$SEED" "$CASES" "$RUN_URL" "$(failed_cases)"
}

body | "$here/open-or-comment-issue.sh" "$title"
