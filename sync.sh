#!/usr/bin/env bash
# Sync local auto-compact hooks installation with the GitHub repository.
# Usage:
#   ./sync.sh              # pull latest + update local hooks
#   ./sync.sh --dry-run    # show what would change without modifying anything
#   ./sync.sh --check      # exit 0 if in sync, exit 1 if outdated

set -euo pipefail

REPO_URL="https://github.com/dimcher/claude-auto-compact.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
CLONE_DIR=$(mktemp -d)/claude-auto-compact-sync
DRY_RUN=false
CHECK_ONLY=false

RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[0;33m'
CYAN='\033[0;36m'
NC='\033[0m'

info() { echo -e "${CYAN}[INFO]${NC} $*"; }
ok()   { echo -e "${GREEN}[OK]${NC} $*"; }
warn() { echo -e "${YELLOW}[WARN]${NC} $*"; }
diff_found() { echo -e "${YELLOW}[DIFF]${NC} $*"; }

for arg in "$@"; do
  case "$arg" in
    --dry-run) DRY_RUN=true ;;
    --check)   CHECK_ONLY=true ;;
  esac
done

cleanup() { rm -rf "$(dirname "$CLONE_DIR")"; }
trap cleanup EXIT

info "Cloning latest from $REPO_URL..."
git clone --depth 1 "$REPO_URL" "$CLONE_DIR" 2>/dev/null || {
  echo -e "${RED}[FAIL]${NC} Could not clone repository" >&2
  exit 1
}

HOOK_NAMES=(idle-compact context-guard context-guard-filter ctxwarn mlx-signal-collector calibrate-thresholds health-dashboard)
OUTDATED=0
UPDATED=0

for hook in "${HOOK_NAMES[@]}"; do
  remote="$CLONE_DIR/hooks/$hook"
  local="$HOOKS_DIR/$hook"

  if [ ! -f "$remote" ]; then
    warn "Hook '$hook' not found in repo (may have been renamed or removed)"
    continue
  fi

  if [ ! -f "$local" ]; then
    diff_found "$hook: NOT INSTALLED locally"
    OUTDATED=$((OUTDATED + 1))
    if ! $CHECK_ONLY && ! $DRY_RUN; then
      cp "$remote" "$local"
      chmod +x "$local"
      ok "$hook: installed"
      UPDATED=$((UPDATED + 1))
    fi
    continue
  fi

  if ! diff -q "$remote" "$local" >/dev/null 2>&1; then
    diff_found "$hook: differs from repo version"
    OUTDATED=$((OUTDATED + 1))
    if ! $CHECK_ONLY && ! $DRY_RUN; then
      cp "$remote" "$local"
      chmod +x "$local"
      ok "$hook: updated"
      UPDATED=$((UPDATED + 1))
    elif $DRY_RUN; then
      info "  Would update: $local"
    fi
  else
    ok "$hook: in sync"
  fi
done

echo ""
if [ $OUTDATED -eq 0 ]; then
  ok "All hooks are in sync with the repository."
  exit 0
else
  if $CHECK_ONLY; then
    warn "$OUTDATED hook(s) out of date. Run './sync.sh' to update."
    exit 1
  elif $DRY_RUN; then
    warn "$OUTDATED hook(s) would be updated. Run without --dry-run to apply."
    exit 0
  else
    ok "$UPDATED hook(s) updated, $((OUTDATED - UPDATED)) skipped."
    echo ""
    info "Restart Claude Code to activate updated hooks."
    exit 0
  fi
fi