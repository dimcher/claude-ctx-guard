#!/usr/bin/env bash
# Prints compiled=true when the content key differs between two revisions, so CI builds the macOS
# binaries only when a change could alter them. An unknown base (a new branch) or
# a key that cannot be read counts as a change.
#
# Usage: touches-compiled.sh <base-revision> <head-revision>

set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
base="${1:-}"
head="${2:-HEAD}"

key_at() {
    "$here/rust-key.sh" . "$1" 2>/dev/null || echo none
}

known_base() {
    [ -n "$base" ] && ! [[ "$base" =~ ^0+$ ]] && git cat-file -e "$base^{commit}" 2>/dev/null
}

same_known_key() {
    local before after
    before="$(key_at "$base")"
    after="$(key_at "$head")"
    [ "$before" != none ] && [ "$before" = "$after" ]
}

if known_base && same_known_key; then
    echo compiled=false
else
    echo compiled=true
fi
