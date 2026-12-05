#!/usr/bin/env bash
# Update local claude-ctx-guard hooks to the latest version from GitHub.
# Usage:
#   ./update.sh              # update all hooks to latest
#   ./update.sh --check      # check if update available (exit 0 = up to date, 1 = outdated)
#   ./update.sh --dry-run    # show what would change without modifying anything
#
# One-liner (always gets the latest updater before running):
#   curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/main/update.sh | bash

set -euo pipefail

REPO_URL="https://github.com/dimcher/claude-ctx-guard.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
CLONE_DIR=$(mktemp -d)/claude-ctx-guard-update
CHECK_ONLY=false
DRY_RUN=false

RED='\033[0;31m'; GREEN='\033[0;32m'; YELLOW='\033[0;33m'; CYAN='\033[0;36m'; NC='\033[0m'
info() { echo -e "${CYAN}[INFO]${NC} $*"; }
ok()   { echo -e "${GREEN}[OK]${NC} $*"; }
warn() { echo -e "${YELLOW}[WARN]${NC} $*"; }

for arg in "$@"; do
  case "$arg" in
    --check)   CHECK_ONLY=true ;;
    --dry-run) DRY_RUN=true ;;
  esac
done

cleanup() { rm -rf "$(dirname "$CLONE_DIR")"; }
trap cleanup EXIT

info "Fetching latest claude-ctx-guard..."
git clone --depth 1 "$REPO_URL" "$CLONE_DIR" 2>/dev/null || {
  echo -e "${RED}[FAIL]${NC} Could not fetch repository" >&2; exit 1
}

HOOK_NAMES=(idle-compact context-guard context-guard-filter ctxwarn mlx-signal-collector calibrate-thresholds health-dashboard)
OUTDATED=0; UPDATED=0; NEW=0

for hook in "${HOOK_NAMES[@]}"; do
  remote="$CLONE_DIR/hooks/$hook"
  local="$HOOKS_DIR/$hook"
  [ ! -f "$remote" ] && continue

  if [ ! -f "$local" ]; then
    warn "$hook: not installed locally"
    OUTDATED=$((OUTDATED + 1)); NEW=$((NEW + 1))
    if ! $CHECK_ONLY && ! $DRY_RUN; then
      cp "$remote" "$local"; chmod +x "$local"
      ok "$hook: installed"; UPDATED=$((UPDATED + 1))
    fi
  elif ! diff -q "$remote" "$local" >/dev/null 2>&1; then
    warn "$hook: outdated"
    OUTDATED=$((OUTDATED + 1))
    if ! $CHECK_ONLY && ! $DRY_RUN; then
      cp "$remote" "$local"; chmod +x "$local"
      ok "$hook: updated"; UPDATED=$((UPDATED + 1))
    elif $DRY_RUN; then
      info "  Would update: $local"
    fi
  fi
done

echo ""
if [ $OUTDATED -eq 0 ]; then
  ok "All hooks are up to date."
  exit 0
elif $CHECK_ONLY; then
  warn "$OUTDATED hook(s) outdated. Run without --check to update."
  exit 1
elif $DRY_RUN; then
  warn "$OUTDATED hook(s) would be updated. Run without --dry-run to apply."
  exit 0
else
  ok "$UPDATED hook(s) updated ($NEW newly installed)."
  echo ""
  info "Restart Claude Code to activate updated hooks."
  exit 0
fi