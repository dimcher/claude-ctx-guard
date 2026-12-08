#!/usr/bin/env bash
# Compute the next release version from conventional-commit subjects.
# Shared by .github/workflows/auto-release.yml and tests/test_release_version.py.
#
# Usage: next-version.sh <last-tag> <subjects-file> <footers-file>
# Prints the next version as MAJOR.MMM.P (e.g. 0.601.0), or 'skip'.
#
# Rules:
#   breaking change                      -> next major, 1.000.0
#   feat, ci, build, refactor            -> next minor, patch back to 0
#   fix, perf, docs, unprefixed title    -> patch +1
#   test, chore, style only, or nothing  -> skip
# The patch digit tops out at 9: a patch on x.y.9 (or higher) becomes the
# next minor, x.(y+1).0. Anything bigger than a small fix belongs under feat.

set -euo pipefail

LAST=$1
SUBJECTS=$(cat "$2")
FOOTERS=$(cat "$3")
PATCH_MAX=9
MINOR_DIGITS=3

parse_last_tag() {
  local v=${LAST#v}
  MAJOR=${v%%.*}
  SCALED=0
  case "$v" in
    *.*.*) MINOR=${v#*.}; MINOR=${MINOR%%.*}; PATCH=${v##*.} ;;
    *.*)   MINOR=${v#*.}; PATCH=0; SCALED=1 ;;
    *)     MINOR=0; PATCH=0; SCALED=1 ;;
  esac
}

scale_legacy_minor() {
  if [ "$SCALED" = 1 ] && [[ ! "$MINOR" =~ ^0 ]] && (( 10#${MINOR} < 100 )); then
    MINOR=$(( 10#${MINOR} * 100 - 1 ))
    PATCH_MINOR=$(( MINOR + 1 ))
  else
    SCALED=0
    PATCH_MINOR=$MINOR
  fi
}

count_subjects() {
  echo "$SUBJECTS" | grep -Ec "$1" || true
}

has_unprefixed_subject() {
  [ -n "$(echo "$SUBJECTS" | tr -d '[:space:]')" ] \
    && echo "$SUBJECTS" | grep -Evq '^(feat|ci|build|refactor|fix|perf|docs|test|chore|style)(\(.+\))?!?:|^Merge (pull request|branch)'
}

breaking_count() {
  local subjects footers
  subjects=$(count_subjects '^[a-z]+(\(.*\))?!:')
  footers=$(echo "$FOOTERS" | grep -Ec '^BREAKING CHANGE:' || true)
  echo $(( 10#$subjects + 10#$footers ))
}

bump_kind() {
  if [ "$(breaking_count)" -gt 0 ]; then echo major; return; fi
  if [ "$(count_subjects '^(feat|ci|build|refactor)(\(.+\))?!?:')" -gt 0 ]; then echo minor; return; fi
  if [ "$(count_subjects '^(fix|perf|docs)(\(.+\))?!?:')" -gt 0 ] || has_unprefixed_subject; then
    echo patch; return
  fi
  echo skip
}

patch_fits() {
  (( 10#${PATCH} < PATCH_MAX ))
}

minor_version() {
  printf '%s.%0*d.0\n' "$MAJOR" "$MINOR_DIGITS" "$(( 10#${MINOR} + 1 ))"
}

patch_version() {
  printf '%s.%0*d.%d\n' "$MAJOR" "$MINOR_DIGITS" "$(( 10#${PATCH_MINOR} ))" "$(( 10#${PATCH} + 1 ))"
}

next_version() {
  case "$(bump_kind)" in
    major) printf '%d.%0*d.0\n' "$(( MAJOR + 1 ))" "$MINOR_DIGITS" 0 ;;
    minor) minor_version ;;
    patch) if ! patch_fits; then minor_version; else patch_version; fi ;;
    skip)  echo skip ;;
  esac
}

parse_last_tag
scale_legacy_minor
next_version
