#!/usr/bin/env bash
# Prints installer=true when a change touches the installer, the updater, bin/ or the hook list,
# so pull requests run the macOS tests only then. An unknown base (a new branch) counts as a change.
#
# Usage: touches-installer.sh <base-revision> <head-revision>

set -euo pipefail

base="${1:-}"
head="${2:-HEAD}"
INSTALLER_PATHS='^(install\.sh|update\.sh|bin/.*|scripts/hooks\.list|Formula/.*)$'

known_base() {
    [ -n "$base" ] && ! [[ "$base" =~ ^0+$ ]] && git cat-file -e "$base^{commit}" 2>/dev/null
}

touches_installer() {
    git diff --name-only "$base" "$head" | grep -Eq "$INSTALLER_PATHS"
}

if known_base && ! touches_installer; then
    echo installer=false
else
    echo installer=true
fi
