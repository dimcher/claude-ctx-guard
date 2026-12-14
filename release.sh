#!/usr/bin/env bash
# Create a new versioned release of claude-ctx-guard.
# Usage:
#   ./release.sh 0.3.0 "Description of changes"
#
# This script:
# 1. Clones the Homebrew tap into a temporary folder
# 2. Creates an annotated git tag (v0.3.0) and pushes it
# 3. Downloads the release tarball twice and checks both hashes agree
# 4. Updates the tap formula with the new URL and SHA256
# 5. Commits and pushes the tap update to its release branch
#
# Environment: MAIN_REPO (default: this checkout), TAP_URL, TAP_BRANCH (default: main).

set -euo pipefail

VERSION="${1:-}"
MESSAGE="${2:-}"
MAIN_REPO="${MAIN_REPO:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}"
SLUG="dimcher/claude-ctx-guard"
TAP_URL="${TAP_URL:-https://github.com/dimcher/homebrew-tap.git}"
TAP_BRANCH="${TAP_BRANCH:-main}"
FORMULA_NAME="claude-ctx-guard.rb"
FETCH_ATTEMPTS="${FETCH_ATTEMPTS:-5}"
WORK_DIR=$(mktemp -d)
TAP_REPO="$WORK_DIR/homebrew-tap"
FORMULA="$TAP_REPO/$FORMULA_NAME"
TAG="v${VERSION}"

RED='\033[0;31m'; GREEN='\033[0;32m'; CYAN='\033[0;36m'; NC='\033[0m'
info() { echo -e "${CYAN}[INFO]${NC} $*"; }
ok() { echo -e "${GREEN}[OK]${NC} $*"; }
fail() { echo -e "${RED}[FAIL]${NC} $*" >&2; exit 1; }

cleanup() { rm -rf "${WORK_DIR:?}"; }
trap cleanup EXIT

require_version() {
    [ -n "$VERSION" ] || fail "Usage: ./release.sh <version> [message]\n  Example: ./release.sh 0.3.0 \"Added feature X\""
    echo "$VERSION" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$' \
        || fail "Version must be in semver format (e.g., 0.3.0), got: $VERSION"
}

require_main_repo() {
    [ -e "$MAIN_REPO/.git" ] || fail "Main repo not found at $MAIN_REPO"
    if git -C "$MAIN_REPO" tag -l | grep -qx "$TAG"; then
        fail "Tag $TAG already exists. Use a different version."
    fi
}

clone_tap() {
    git clone --quiet --branch "$TAP_BRANCH" "$TAP_URL" "$TAP_REPO" || fail "Could not clone the tap $TAP_URL"
    [ -f "$FORMULA" ] || fail "Formula not found at $FORMULA"
}

push_tag() {
    git -C "$MAIN_REPO" tag -a "$TAG" -m "${MESSAGE:-$TAG}"
    git -C "$MAIN_REPO" push origin "refs/tags/$TAG"
    ok "Tag $TAG created and pushed"
}

tarball_url() {
    echo "https://github.com/$SLUG/archive/refs/tags/${TAG}.tar.gz"
}

fetch_tarball() {
    local out="$1" attempt
    for attempt in $(seq 1 "$FETCH_ATTEMPTS"); do
        curl -fsSL --retry 3 --max-time 120 -o "$out" "$(tarball_url)" && [ -s "$out" ] && return 0
        info "Tarball not available yet (attempt $attempt of $FETCH_ATTEMPTS)" >&2
        sleep "${FETCH_PAUSE:-3}"
    done
    return 1
}

sha_of() {
    shasum -a 256 "$1" | awk '{print $1}'
}

valid_sha() {
    echo "$1" | grep -qE '^[0-9a-f]{64}$'
}

tag_cleanup_hint() {
    echo "The tag $TAG is already pushed. Remove it with: git push origin --delete $TAG && git tag -d $TAG"
}

tarball_sha() {
    local first second
    fetch_tarball "$WORK_DIR/first.tar.gz" || fail "Could not download the release tarball. $(tag_cleanup_hint)"
    fetch_tarball "$WORK_DIR/second.tar.gz" || fail "Could not download the release tarball. $(tag_cleanup_hint)"
    first=$(sha_of "$WORK_DIR/first.tar.gz")
    second=$(sha_of "$WORK_DIR/second.tar.gz")
    valid_sha "$first" || fail "Tarball hash is not a SHA256: $first. $(tag_cleanup_hint)"
    [ "$first" = "$second" ] || fail "Two downloads of the tarball gave different hashes. $(tag_cleanup_hint)"
    echo "$first"
}

rewrite_formula() {
    local sha="$1" staged="$WORK_DIR/formula.new"
    awk -v url="$(tarball_url)" -v sha="$sha" '
        /^  (version|sha256) "/ { next }
        /^  url "/ { print "  url \"" url "\""; print "  sha256 \"" sha "\""; next }
        { print }
    ' "$FORMULA" > "$staged"
    mv "$staged" "$FORMULA"
}

push_tap() {
    local sha="$1"
    git -C "$TAP_REPO" add "$FORMULA_NAME"
    git -C "$TAP_REPO" commit -m "Update claude-ctx-guard to $TAG

SHA256: $sha
${MESSAGE:-}"
    git -C "$TAP_REPO" push origin "HEAD:refs/heads/$TAP_BRANCH"
}

print_done() {
    echo ""
    ok "Release $TAG complete!"
    echo ""
    echo "Users can now update with:"
    echo "  brew update && brew upgrade claude-ctx-guard"
    echo ""
    echo "To verify: brew info claude-ctx-guard"
}

main() {
    local sha
    require_version
    require_main_repo
    info "Creating release $TAG..."
    clone_tap
    push_tag
    info "Computing SHA256 for release tarball..."
    sha=$(tarball_sha)
    valid_sha "$sha" || fail "Tarball hash is not a SHA256: $sha. $(tag_cleanup_hint)"
    ok "SHA256: $sha"
    rewrite_formula "$sha"
    push_tap "$sha"
    ok "Tap updated and pushed"
    print_done
}

main
