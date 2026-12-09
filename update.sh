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
BIN_DIR="$HOME/.claude/scripts/bin"
SETTINGS_FILE="$HOME/.claude/settings.json"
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

HOOK_NAMES=(idle-compact context-guard context-guard-filter ctxwarn bash-budget output-budget calibrate-thresholds health-dashboard context-base)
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

sync_file() {
  local remote=$1 local=$2 mode=$3 label=$4
  [ ! -f "$remote" ] && return 0
  if [ -f "$local" ] && diff -q "$remote" "$local" >/dev/null 2>&1; then
    return 0
  fi
  if [ -f "$local" ] && [ "$mode" = 755 ] && ! grep -q "claude-ctx-guard" "$local"; then
    warn "$label: $local exists and is not ours; left as is"
    return 0
  fi
  warn "$label: outdated or missing"
  OUTDATED=$((OUTDATED + 1))
  if ! $CHECK_ONLY && ! $DRY_RUN; then
    mkdir -p "$(dirname "$local")"
    cp "$remote" "$local"; chmod "$mode" "$local"
    ok "$label: updated"; UPDATED=$((UPDATED + 1))
  fi
}

for module in ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py ctx_guard_compact_points.py; do
  sync_file "$CLONE_DIR/hooks/$module" "$HOOKS_DIR/$module" 644 "$module"
done
for script in shrink claude-roomy; do
  sync_file "$CLONE_DIR/bin/$script" "$BIN_DIR/$script" 755 "$script"
done

rewire_settings() {
  local python_bin
  python_bin=$(python3 -c 'import sys; print(getattr(sys, "_base_executable", "") or sys.executable)')
  mkdir -p "$HOME/.claude/context-guard"
  printf '%s\n' "$python_bin" > "$HOME/.claude/context-guard/python"
  if [ ! -f "$HOOKS_DIR/ctx_guard_settings.py" ]; then
    warn "ctx_guard_settings.py missing; run install.sh to wire new hooks into settings.json"
    return 0
  fi
  if [ -f "$SETTINGS_FILE" ]; then
    cp "$SETTINGS_FILE" "${SETTINGS_FILE}.bak.$(date +%s)"
  fi
  if "$python_bin" "$HOOKS_DIR/ctx_guard_settings.py" "$SETTINGS_FILE" "$HOOKS_DIR" "$python_bin"; then
    ok "settings.json hook entries refreshed (backup saved)"
  else
    warn "settings.json does not parse, so new hooks (bash-budget, output-budget) are NOT wired; fix it and run update.sh again"
  fi
}

RUST_BINARIES=(context-guard-filter context-guard bash-budget output-budget ctxwarn)
RUST_MANIFEST="$HOME/.claude/context-guard/rust-binaries.sha256"
STALE_DIR="$BIN_DIR/.stale"

file_sha() {
  shasum -a 256 "$1" | cut -d' ' -f1
}

recorded_sha() {
  [ -f "$RUST_MANIFEST" ] && awk -v name="$1" '$2 == name {print $1}' "$RUST_MANIFEST"
}

is_our_binary() {
  local path="$BIN_DIR/$1" recorded
  recorded=$(recorded_sha "$1" || true)
  [ -f "$path" ] && [ -n "$recorded" ] && [ "$(file_sha "$path")" = "$recorded" ]
}

move_binary_aside() {
  mkdir -p "$STALE_DIR"
  mv "$BIN_DIR/$1" "$STALE_DIR/$1.$(date +%s)"
}

place_binary() {
  local binary="$1"
  if [ -e "$BIN_DIR/$binary" ] && ! is_our_binary "$binary"; then
    move_binary_aside "$binary"
    warn "$BIN_DIR/$binary was not installed by us; moved it to $STALE_DIR"
  fi
  cp "$CLONE_DIR/target/release/$binary" "$BIN_DIR/$binary"
  chmod 755 "$BIN_DIR/$binary"
}

record_binaries() {
  local binary
  mkdir -p "$(dirname "$RUST_MANIFEST")"
  : > "$RUST_MANIFEST"
  for binary in "${RUST_BINARIES[@]}"; do
    [ -f "$BIN_DIR/$binary" ] && echo "$(file_sha "$BIN_DIR/$binary")  $binary" >> "$RUST_MANIFEST"
  done
  return 0
}

install_rust_binaries() {
  local binary
  mkdir -p "$BIN_DIR"
  for binary in "${RUST_BINARIES[@]}"; do
    [ -f "$CLONE_DIR/target/release/$binary" ] || continue
    place_binary "$binary"
  done
  record_binaries
  ok "Compiled Rust hooks rebuilt and installed"
}

set_aside_stale_binaries() {
  local binary moved=0
  for binary in "${RUST_BINARIES[@]}"; do
    [ -e "$BIN_DIR/$binary" ] || continue
    if ! is_our_binary "$binary"; then
      warn "$BIN_DIR/$binary is not on our checksum list; left as is, it may be older than the Python hooks"
      continue
    fi
    move_binary_aside "$binary"
    moved=$((moved + 1))
  done
  [ $moved -eq 0 ] && return 0
  rm -f "$RUST_MANIFEST"
  warn "Could not rebuild the Rust hooks; moved $moved old binaries to $STALE_DIR so the updated Python hooks run"
}

rust_build_works() {
  command -v cargo >/dev/null 2>&1 && (cd "$CLONE_DIR" && cargo build --release --quiet)
}

refresh_rust_binaries() {
  if rust_build_works; then
    install_rust_binaries
  else
    set_aside_stale_binaries
  fi
}

OLD_MLX_PLIST="$HOME/Library/LaunchAgents/com.claude.mlx-signal-collector.plist"
OLD_SIGNAL_FILES=("$HOME/.claude/context-guard/signals/mlx.json" "$HOME/.claude/context-guard/signals/idle_compact.json")

remove_old_mlx_agent() {
  if [ -f "$OLD_MLX_PLIST" ]; then
    launchctl unload "$OLD_MLX_PLIST" 2>/dev/null || true
    rm -f "$OLD_MLX_PLIST"
    ok "Removed old MLX launchd agent (feature was removed)"
  fi
}

remove_old_signal_files() {
  local file
  for file in "${OLD_SIGNAL_FILES[@]}"; do
    rm -f "$file"
  done
}

remove_old_mlx_collector() {
  local old="$HOOKS_DIR/mlx-signal-collector"
  remove_old_mlx_agent
  if [ -e "$old" ] || [ -L "$old" ]; then
    rm -f "$old"
    ok "Removed old mlx-signal-collector (feature was removed)"
  fi
  remove_old_signal_files
}

if ! $CHECK_ONLY && ! $DRY_RUN; then
  remove_old_mlx_collector
fi

if [ $OUTDATED -gt 0 ] && ! $CHECK_ONLY && ! $DRY_RUN; then
  refresh_rust_binaries
  rewire_settings
fi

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