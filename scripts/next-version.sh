#!/usr/bin/env bash
# Compute the next release version from conventional-commit subjects.
# Shared by .github/workflows/auto-release.yml and tests/test_release_version.py
# so the logic that just stalled releases silently can never drift untested.
#
# Usage: next-version.sh <last-tag> <subjects-file> <footers-file>
# Prints the next version (e.g. 0.601), or 'skip' when nothing releasable landed.
# Outputs:
#   NEXT_VERSION   version or skip
#   PREV_TAG       the tag release notes should diff against

set -euo pipefail

LAST=$1
SUBJECTS=$(cat "$2")
FOOTERS=$(cat "$3")

V=${LAST#v}
MAJOR=${V%%.*}
# Two-segment tags (v0.6, v1.2) are the LEGACY short-minor form: the minor
# means thousandths (v0.6 == v0.600). Three-segment tags use their minor
# as-is (v0.001 feat -> 0.002 per the zero-padding rule; v1.2.3 stays 1.x.y).
SCALED=0
case "$V" in
  *.*.*) MINOR=${V#*.}; MINOR=${MINOR%%.*}; PATCH=${V##*.} ;;
  *.*)   MINOR=${V#*.}; PATCH=0; SCALED=1 ;;
  *)     MINOR=0; PATCH=0; SCALED=1 ;;
esac
# Always emit a 3-digit padded minor (v0.6 -> v0.600). Scale only UNPADDED
# legacy minors (v0.6, v1.2): a minor with a leading zero (v0.001) is already
# in padded form and bumps as written (v0.001 feat -> 0.002). The scaling
# itself IS the bump on a minor bump; a patch bump must land on the scaled
# value (v0.4 -> 0.400.1, not 0.399.1).
MINOR_DIGITS=3
if [ "$SCALED" = 1 ] && [[ ! "$MINOR" =~ ^0 ]] && (( 10#${MINOR} < 100 )); then
  MINOR=$(( 10#${MINOR} * 100 - 1 ))
else
  SCALED=0
fi
bump_minor() { printf '%0*d' "$MINOR_DIGITS" "$(( 10#${MINOR} + 1 ))"; }
# MINOR for the patch-bump path: unscaled (already padded) or scaled+1.
if [ "$SCALED" = 1 ]; then PATCH_MINOR=$(( MINOR + 1 )); else PATCH_MINOR=$MINOR; fi

FEATS=$(echo "$SUBJECTS" | grep -Ec '^(feat|ci|build|refactor)(\(.+\))?!?:' || true)
FIXES=$(echo "$SUBJECTS" | grep -Ec '^(fix|perf)(\(.+\))?!?:' || true)
# Two grep counts must be ADDED as integers; concatenating them produced a
# multiline string and made [ "$BREAKING" -gt 0 ] fail with 'integer expected'.
BREAKING_SUBJECTS=$(echo "$SUBJECTS" | grep -Ec '^(feat|fix|refactor|perf)(\(.*\))?!:' || true)
BREAKING_FOOTERS=$(echo "$FOOTERS" | grep -Ec '^BREAKING CHANGE:' || true)
BREAKING=$(( 10#$BREAKING_SUBJECTS + 10#$BREAKING_FOOTERS ))

if [ "$BREAKING" -gt 0 ]; then
  VERSION="$((MAJOR+1)).0.0"
elif [ "$FEATS" -gt 0 ]; then
  VERSION="$MAJOR.$(bump_minor)"
elif [ "$FIXES" -gt 0 ]; then
  VERSION="$MAJOR.$PATCH_MINOR.$((PATCH+1))"
elif [ -n "$(echo "$SUBJECTS" | tr -d '[:space:]')" ] \
     && echo "$SUBJECTS" | grep -Evq '^(docs|test|chore|style)(\(.+\))?!?:|^Merge (pull request|branch)'; then
  # Fallback: squash-merge titles that never got a conventional prefix
  # (e.g. "Wire calibrated thresholds... (#8)") used to fall through and
  # silently stall releases at the last tag. Give them a patch bump.
  VERSION="$MAJOR.$PATCH_MINOR.$((PATCH+1))"
else
  # docs/test/chore-only (or empty range): no release.
  echo "skip"
  exit 0
fi

echo "$VERSION"
