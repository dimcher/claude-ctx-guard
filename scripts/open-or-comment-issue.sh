#!/usr/bin/env bash
# Opens one issue with the given title, or adds a comment to it if it is still open. The body is
# read from stdin. Used by the nightly workflow so a failure that repeats stays in one issue.
#
# Usage: open-or-comment-issue.sh <title> < body

set -euo pipefail

title="$1"

open_issue() {
    gh issue list --state open --search "\"$title\" in:title" --json number --jq '.[0].number // empty' </dev/null
}

existing="$(open_issue)"
if [ -n "$existing" ]; then
    gh issue comment "$existing" --body-file -
else
    gh issue create --title "$title" --body-file -
fi
