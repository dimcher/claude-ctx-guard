#!/usr/bin/env bash
# Prints the content key of the Rust sources: the same key means the same compiled hooks.
# Shared by .github/workflows/auto-release.yml (asset names) and scripts/rust-binaries.sh (lookup).
#
# Usage: rust-key.sh [repo-dir] [revision]

set -euo pipefail

cd "${1:-.}"
tree=$(git ls-tree -r "${2:-HEAD}" -- rust Cargo.toml Cargo.lock)
[ -n "$tree" ] || exit 1
printf '%s\n' "$tree" | shasum -a 256 | cut -c1-16
