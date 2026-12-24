#!/usr/bin/env bash
# Manual fallback for a claude-ctx-guard release. Releases are normally made by
# .github/workflows/auto-release.yml on every push to master (or: gh workflow run auto-release.yml --ref master),
# which also builds the release assets and updates the tap. This script only tags and updates the tap,
# so it refuses to run without --manual.
# Usage:
#   ./release.sh --manual 0.3.0 "Description of changes"
#
# With --manual it:
# 1. Checks that this checkout is on master, clean, pushed, not already released, and that the tag is new on origin
# 2. Clones the Homebrew tap into a temporary folder
# 3. Creates an annotated git tag (v0.3.0) and pushes it
# 4. Downloads the release tarball twice and checks both hashes agree
# 5. Updates the tap formula with the new URL and SHA256
# 6. Commits and pushes the tap update to its release branch
#
# Environment: MAIN_REPO (default: this checkout), TAP_URL, TAP_BRANCH (default: main),
# RELEASE_BRANCH (default: master).

set -euo pipefail

MANUAL=false
POSITIONAL=()
for arg in "$@"; do
    case "$arg" in
        --manual) MANUAL=true ;;
        *) POSITIONAL+=("$arg") ;;
    esac
done
VERSION="${POSITIONAL[0]:-}"
MESSAGE="${POSITIONAL[1]:-}"
RELEASE_BRANCH="${RELEASE_BRANCH:-master}"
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

require_manual() {
    $MANUAL && return 0
    fail "Releases are made by the auto-release workflow on every push to master.
  To start one now:        gh workflow run auto-release.yml --ref master
  To tag and update the tap from this machine anyway: ./release.sh --manual <version> [message]"
}

require_version() {
    [ -n "$VERSION" ] || fail "Usage: ./release.sh --manual <version> [message]\n  Example: ./release.sh --manual 0.3.0 \"Added feature X\""
    echo "$VERSION" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$' \
        || fail "Version must be in semver format (e.g., 0.3.0), got: $VERSION"
}

require_main_repo() {
    [ -e "$MAIN_REPO/.git" ] || fail "Main repo not found at $MAIN_REPO"
    if git -C "$MAIN_REPO" tag -l | grep -qx "$TAG"; then
        fail "Tag $TAG already exists. Use a different version."
    fi
}

require_release_branch() {
    local branch
    branch=$(git -C "$MAIN_REPO" rev-parse --abbrev-ref HEAD)
    [ "$branch" = "$RELEASE_BRANCH" ] || fail "Release from $RELEASE_BRANCH, not $branch"
}

require_clean_tree() {
    [ -z "$(git -C "$MAIN_REPO" status --porcelain)" ] || fail "The checkout has uncommitted changes; commit or stash them first"
}

require_head_pushed() {
    local local_head remote_head
    local_head=$(git -C "$MAIN_REPO" rev-parse HEAD)
    remote_head=$(git -C "$MAIN_REPO" ls-remote origin "refs/heads/$RELEASE_BRANCH" | awk '{print $1}')
    [ "$local_head" = "$remote_head" ] || fail "HEAD is not what origin/$RELEASE_BRANCH points at; pull or push first"
}

require_new_remote_tag() {
    [ -z "$(git -C "$MAIN_REPO" ls-remote --tags origin "refs/tags/$TAG")" ] || fail "Tag $TAG already exists on origin. Use a different version."
}

local_version_tags_at_head() {
    git -C "$MAIN_REPO" tag --points-at HEAD | grep -E '^v[0-9]' || true
}

remote_version_tags_at_head() {
    local head
    head=$(git -C "$MAIN_REPO" rev-parse HEAD)
    git -C "$MAIN_REPO" ls-remote --tags origin \
        | awk -v head="$head" '$1 == head && $2 ~ "^refs/tags/v[0-9]" { sub("^refs/tags/", "", $2); sub("\\^\\{\\}$", "", $2); print $2 }'
}

version_tags_at_head() {
    { local_version_tags_at_head; remote_version_tags_at_head; } | awk 'NF && !seen[$0]++'
}

require_untagged_head() {
    local tags
    tags=$(version_tags_at_head)
    [ -z "$tags" ] || fail "HEAD is already released as $(echo "$tags" | tr '\n' ' '); commit the changes for $TAG first"
}

require_release_state() {
    require_main_repo
    require_release_branch
    require_clean_tree
    require_head_pushed
    require_new_remote_tag
    require_untagged_head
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

tap_failure_hint() {
    echo "Update $FORMULA_NAME in $TAP_URL by hand: url \"$(tarball_url)\" and sha256 \"$1\". $(tag_cleanup_hint)"
}

push_tap() {
    local sha="$1"
    git -C "$TAP_REPO" add "$FORMULA_NAME"
    git -C "$TAP_REPO" commit -m "Update claude-ctx-guard to $TAG

SHA256: $sha
${MESSAGE:-}" || fail "Could not commit the tap update. $(tap_failure_hint "$sha")"
    git -C "$TAP_REPO" push origin "HEAD:refs/heads/$TAP_BRANCH" || fail "Could not push the tap update. $(tap_failure_hint "$sha")"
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
    require_manual
    require_version
    require_release_state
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
