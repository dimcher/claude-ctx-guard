#!/usr/bin/env bash
# Create a new versioned release of claude-ctx-guard.
# Usage:
#   ./release.sh 0.3.0 "Description of changes"
#
# This script:
# 1. Creates an annotated git tag (v0.3.0)
# 2. Pushes the tag to GitHub
# 3. Computes SHA256 of the release tarball
# 4. Updates the Homebrew tap formula with new URL + SHA256
# 5. Commits and pushes the tap update
#
# After running, `brew upgrade claude-ctx-guard` will detect the new version.

set -euo pipefail

VERSION="${1:-}"
MESSAGE="${2:-}"
MAIN_REPO="/tmp/claude-auto-compact"
TAP_REPO="/tmp/homebrew-tap"
FORMULA="$TAP_REPO/claude-ctx-guard.rb"

RED='\033[0;31m'; GREEN='\033[0;32m'; CYAN='\033[0;36m'; NC='\033[0m'
info() { echo -e "${CYAN}[INFO]${NC} $*"; }
ok() { echo -e "${GREEN}[OK]${NC} $*"; }
fail() { echo -e "${RED}[FAIL]${NC} $*"; exit 1; }

if [ -z "$VERSION" ]; then
    fail "Usage: ./release.sh <version> [message]\n  Example: ./release.sh 0.3.0 \"Added feature X\""
fi

TAG="v${VERSION}"

# Validate version format
if ! echo "$VERSION" | grep -qE '^[0-9]+\.[0-9]+\.[0-9]+$'; then
    fail "Version must be in semver format (e.g., 0.3.0), got: $VERSION"
fi

# Check repos exist
[ -d "$MAIN_REPO/.git" ] || fail "Main repo not found at $MAIN_REPO"
[ -d "$TAP_REPO/.git" ] || fail "Tap repo not found at $TAP_REPO"
[ -f "$FORMULA" ] || fail "Formula not found at $FORMULA"

info "Creating release $TAG..."

# Step 1: Create and push tag
cd "$MAIN_REPO"
if git tag -l | grep -q "^${TAG}$"; then
    fail "Tag $TAG already exists. Use a different version."
fi

git tag -a "$TAG" -m "${MESSAGE:-$TAG}"
git push origin "$TAG"
ok "Tag $TAG created and pushed"

# Step 2: Compute SHA256
info "Computing SHA256 for release tarball..."
SHA256=$(curl -sL "https://github.com/dimcher/claude-ctx-guard/archive/refs/tags/${TAG}.tar.gz" | shasum -a 256 | awk '{print $1}')
ok "SHA256: $SHA256"

# Step 3: Update formula
info "Updating Homebrew formula..."
cd "$TAP_REPO"

# Replace url line
sed -i '' "s|url \".*\"|url \"https://github.com/dimcher/claude-ctx-guard/archive/refs/tags/${TAG}.tar.gz\"|" "$FORMULA"

# Replace or add sha256 line (handle both cases: existing sha256 or version line)
if grep -q 'sha256 "' "$FORMULA"; then
    sed -i '' "s|sha256 \".*\"|sha256 \"${SHA256}\"|" "$FORMULA"
else
    # Insert sha256 after url line
    sed -i '' "/^  url /a\\
  sha256 \"${SHA256}\"
" "$FORMULA"
fi

# Remove version line if present (tagged releases don't need it)
sed -i '' '/^  version "/d' "$FORMULA"

ok "Formula updated to $TAG"

# Step 4: Commit and push tap
git add claude-ctx-guard.rb
git commit -m "Update claude-ctx-guard to $TAG

SHA256: $SHA256
${MESSAGE:-}"
git push
ok "Tap updated and pushed"

echo ""
ok "Release $TAG complete!"
echo ""
echo "Users can now update with:"
echo "  brew update && brew upgrade claude-ctx-guard"
echo ""
echo "To verify: brew info claude-ctx-guard"