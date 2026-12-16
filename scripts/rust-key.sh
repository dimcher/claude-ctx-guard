#!/usr/bin/env bash
# Prints the content key of everything that decides the compiled hooks: the Rust sources, the list of
# binaries and the packaging script. The same key means the same release asset.
# Shared by .github/workflows/auto-release.yml (asset names) and scripts/rust-binaries.sh (lookup).
#
# Usage: rust-key.sh [repo-dir] [revision]

set -euo pipefail

cd "${1:-.}"
tree=$(git ls-tree -r "${2:-HEAD}" -- rust Cargo.toml Cargo.lock scripts/rust-binaries.list scripts/package-prebuilt.sh scripts/package-prebuilt-linux.sh scripts/package-prebuilt-windows.sh)
[ -n "$tree" ] || exit 1
if command -v shasum >/dev/null 2>&1; then
    printf '%s\n' "$tree" | shasum -a 256 | cut -c1-16
else
    printf '%s\n' "$tree" | sha256sum | cut -c1-16
fi
