#!/usr/bin/env bash
# Update local context-guard hooks to the latest version from GitHub.
# Usage:
#   ./update.sh              # update all hooks to latest
#   ./update.sh --check      # check if update available (exit 0 = up to date, 1 = outdated)
#   ./update.sh --dry-run    # show what would change without modifying anything
#
# The /ctxGuard skill is refreshed only when install.sh put it there and it was not edited since.
#
# One-liner (always gets the latest updater before running):
#   curl -fsSL https://raw.githubusercontent.com/dimcher/context-guard/master/update.sh | bash

set -euo pipefail

is_windows() {
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) return 0 ;;
  esac
  return 1
}

mixed_path() {
  cygpath -m "$1" 2>/dev/null || printf '%s\n' "$1"
}

windows_home() {
  if [ -n "${USERPROFILE:-}" ]; then mixed_path "$USERPROFILE"; else mixed_path "$HOME"; fi
}

if is_windows; then
  HOME=$(windows_home)
  export HOME
fi

REPO_URL="https://github.com/dimcher/context-guard.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
BIN_DIR="$HOME/.claude/scripts/bin"
DASHBOARD_DIR="$HOME/.claude/scripts/dashboard"
DASHBOARD_FILES=(server.py index.html dist/main.js dist/main.js.map vendor/chart.umd.js)
SETTINGS_FILE="$HOME/.claude/settings.json"
STATE_DIR="$HOME/.claude/context-guard"
HOOK_MANIFEST="$STATE_DIR/installed-hooks.sha256"
DASHBOARD_MANIFEST="$STATE_DIR/installed-dashboard.sha256"
SKILL_DIR="$HOME/.claude/skills/ctxGuard"
SKILL_MANIFEST="$STATE_DIR/installed-skill.sha256"
CLONE_DIR=$(mktemp -d)/context-guard-update
is_windows && CLONE_DIR=$(mixed_path "$CLONE_DIR")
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
    *)         warn "Unknown argument: $arg (ignored; use --check or --dry-run)" ;;
  esac
done

cleanup() { rm -rf "$(dirname "$CLONE_DIR")"; }
trap cleanup EXIT

latest_release_tag() {
  git ls-remote --tags --refs "$REPO_URL" 'v*' 2>/dev/null \
    | awk '{ sub("refs/tags/", "", $2); if ($2 ~ /^v[0-9]+\.[0-9]+\.[0-9]+$/) print $2 }' \
    | sort -t. -k1.2,1n -k2,2n -k3,3n | tail -n 1
}

clone_ref() {
  if [ -n "${CTX_GUARD_REF:-}" ]; then
    echo "$CTX_GUARD_REF"
  else
    latest_release_tag
  fi
}

clone_release() {
  local ref
  ref=$(clone_ref)
  if [ -n "$ref" ]; then
    git clone --depth 1 --branch "$ref" "$REPO_URL" "$1"
  else
    git clone --depth 1 "$REPO_URL" "$1"
  fi
}

info "Fetching latest context-guard release..."
clone_release "$CLONE_DIR" 2>/dev/null || {
  echo -e "${RED}[FAIL]${NC} Could not fetch repository" >&2; exit 1
}

run_release_updater() {
  local status=0
  info "This release has no scripts/hooks.list, so its own update.sh does the update"
  bash "$CLONE_DIR/update.sh" "$@" || status=$?
  exit "$status"
}

[ -f "$CLONE_DIR/scripts/hooks.list" ] || run_release_updater "$@"

HOOK_NAMES=()
SHARED_MODULES=()
HOOK_TOOLS=()
OUTDATED=0; UPDATED=0; NEW=0; LEGACY_WIRED=false

add_listed_name() {
  case "$1" in
    module) SHARED_MODULES+=("$2") ;;
    hook) HOOK_NAMES+=("$2") ;;
    tool) HOOK_TOOLS+=("$2") ;;
  esac
}

load_hook_lists() {
  local kind name
  while read -r kind name _; do
    add_listed_name "$kind" "$name"
  done < "$CLONE_DIR/scripts/hooks.list"
}

load_hook_lists

will_write() {
  ! $CHECK_ONLY && ! $DRY_RUN
}

python3_works() {
  ! is_macos_python_stub python3 || return 1
  python3 -c '' >/dev/null 2>&1
}

needs_windows_shebang() {
  is_windows && ! python3_works && head -n 1 "$1" | grep -q '^#!/usr/bin/env python3'
}

use_windows_shebang() {
  needs_windows_shebang "$1" || return 0
  { echo '#!/usr/bin/env python'; tail -n +2 "$1"; } > "$1.tmp"
  mv "$1.tmp" "$1"
  chmod 755 "$1"
}

has_windows_shebang() {
  head -n 1 "$1" | grep -qx '#!/usr/bin/env python'
}

same_script() {
  if needs_windows_shebang "$1" && has_windows_shebang "$2"; then
    diff -q <(tail -n +2 "$1") <(tail -n +2 "$2") >/dev/null 2>&1
  else
    diff -q "$1" "$2" >/dev/null 2>&1
  fi
}

sync_file() {
  local remote=$1 local=$2 mode=$3 label=$4
  [ ! -f "$remote" ] && return 0
  if [ -f "$local" ] && same_script "$remote" "$local"; then
    return 0
  fi
  if [ -f "$local" ] && [ "$mode" = 755 ] && ! grep -qE 'context-guard|claude-ctx-guard' "$local"; then
    warn "$label: $local exists and is not ours; left as is"
    return 0
  fi
  warn "$label: outdated or missing"
  OUTDATED=$((OUTDATED + 1))
  if ! $CHECK_ONLY && ! $DRY_RUN; then
    mkdir -p "$(dirname "$local")"
    cp "$remote" "$local"; chmod "$mode" "$local"
    [ "$mode" = 755 ] && use_windows_shebang "$local"
    ok "$label: updated"; UPDATED=$((UPDATED + 1))
  fi
}

file_sha() {
  if command -v shasum >/dev/null 2>&1; then
    shasum -a 256 "$1" | cut -d' ' -f1
  else
    sha256sum "$1" | cut -d' ' -f1
  fi
}

manifest_sha() {
  [ -f "$HOOK_MANIFEST" ] || return 0
  awk -v name="$1" '$2 == name {print $1}' "$HOOK_MANIFEST"
}

record_hook() {
  local name=$1 staged
  mkdir -p "$STATE_DIR"
  staged=$(mktemp)
  if [ -f "$HOOK_MANIFEST" ]; then
    awk -v name="$name" '$2 != name' "$HOOK_MANIFEST" > "$staged"
  fi
  printf '%s  %s\n' "$(file_sha "$HOOKS_DIR/$name")" "$name" >> "$staged"
  mv -f "$staged" "$HOOK_MANIFEST"
}

matches_manifest() {
  local recorded
  recorded=$(manifest_sha "$1")
  [ -n "$recorded" ] && [ "$(file_sha "$HOOKS_DIR/$1")" = "$recorded" ]
}

manifest_present() {
  [ -s "$HOOK_MANIFEST" ]
}

in_manifest() {
  [ -n "$(manifest_sha "$1")" ]
}

legacy_install_wired() {
  ! manifest_present && [ -f "$SETTINGS_FILE" ] && grep -qF "$HOOKS_DIR/context-guard" "$SETTINGS_FILE"
}

links_into_brew_hooks() {
  local target
  target=$(readlink "$HOOKS_DIR/$1" 2>/dev/null) || return 1
  case "$target" in
    */context-guard/*libexec/hooks/"$1") return 0 ;;
  esac
  return 1
}

skip_brew_hook() {
  info "$1: managed by Homebrew; run brew upgrade context-guard"
}

detect_legacy_install() {
  if legacy_install_wired; then
    LEGACY_WIRED=true
  fi
}

hook_may_be_replaced() {
  local name=$1
  [ ! -e "$HOOKS_DIR/$name" ] && return 0
  diff -q "$CLONE_DIR/hooks/$name" "$HOOKS_DIR/$name" >/dev/null 2>&1 && return 0
  matches_manifest "$name" || $LEGACY_WIRED
}

record_when_current() {
  local name=$1
  $CHECK_ONLY && return 0
  $DRY_RUN && return 0
  if [ -f "$HOOKS_DIR/$name" ] && diff -q "$CLONE_DIR/hooks/$name" "$HOOKS_DIR/$name" >/dev/null 2>&1; then
    record_hook "$name"
  fi
}

skip_foreign_hook() {
  if in_manifest "$1"; then
    warn "$1: $HOOKS_DIR/$1 was changed since it was installed; left as is"
  else
    warn "$1: $HOOKS_DIR/$1 exists and is not ours; left as is, and its settings.json entry is not changed"
  fi
}

sync_module() {
  local name=$1
  [ -f "$CLONE_DIR/hooks/$name" ] || return 0
  if links_into_brew_hooks "$name"; then
    skip_brew_hook "$name"
    return 0
  fi
  if ! hook_may_be_replaced "$name"; then
    skip_foreign_hook "$name"
    return 0
  fi
  sync_file "$CLONE_DIR/hooks/$name" "$HOOKS_DIR/$name" 644 "$name"
  record_when_current "$name"
}

install_core_hook() {
  local hook=$1 verb=$2
  cp "$CLONE_DIR/hooks/$hook" "$HOOKS_DIR/$hook"; chmod +x "$HOOKS_DIR/$hook"
  record_hook "$hook"
  ok "$hook: $verb"; UPDATED=$((UPDATED + 1))
}

sync_core_hook() {
  local hook=$1
  local remote="$CLONE_DIR/hooks/$hook" target="$HOOKS_DIR/$hook"
  [ ! -f "$remote" ] && return 0
  if [ ! -f "$target" ]; then
    warn "$hook: not installed locally"
    OUTDATED=$((OUTDATED + 1)); NEW=$((NEW + 1))
    if ! $CHECK_ONLY && ! $DRY_RUN; then install_core_hook "$hook" installed; fi
  elif links_into_brew_hooks "$hook"; then
    skip_brew_hook "$hook"
  elif diff -q "$remote" "$target" >/dev/null 2>&1; then
    record_when_current "$hook"
  elif ! hook_may_be_replaced "$hook"; then
    skip_foreign_hook "$hook"
  else
    warn "$hook: outdated"
    OUTDATED=$((OUTDATED + 1))
    if ! $CHECK_ONLY && ! $DRY_RUN; then
      install_core_hook "$hook" updated
    elif $DRY_RUN; then
      info "  Would update: $target"
    fi
  fi
}

detect_legacy_install

for module in ${SHARED_MODULES[@]+"${SHARED_MODULES[@]}"}; do
  sync_module "$module"
done

for hook in ${HOOK_NAMES[@]+"${HOOK_NAMES[@]}"} ${HOOK_TOOLS[@]+"${HOOK_TOOLS[@]}"}; do
  sync_core_hook "$hook"
done

skill_recorded_sha() {
  [ -f "$SKILL_MANIFEST" ] || return 0
  awk '$2 == "SKILL.md" {print $1}' "$SKILL_MANIFEST"
}

record_skill() {
  printf '%s  %s\n' "$(file_sha "$SKILL_DIR/SKILL.md")" SKILL.md > "$SKILL_MANIFEST"
}

skill_sha_was_shipped() {
  local list="$CLONE_DIR/scripts/shipped-skills.sha256"
  [ -f "$list" ] || return 1
  awk -v sha="$1" '$1 == sha { found = 1 } END { exit !found }' "$list"
}

skill_blob_in_clone_history() {
  local blob
  [ -e "$CLONE_DIR/.git" ] || return 1
  blob=$(git hash-object "$1" 2>/dev/null) || return 1
  git -C "$CLONE_DIR" log --all --raw --no-abbrev --format= -- skills/ctxGuard/SKILL.md 2>/dev/null \
    | awk -v blob="$blob" '$4 == blob { found = 1 } END { exit !found }'
}

skill_is_a_shipped_copy() {
  local target="$SKILL_DIR/SKILL.md" recorded
  recorded=$(skill_recorded_sha)
  [ -n "$recorded" ] && [ "$(file_sha "$target")" = "$recorded" ] && return 0
  skill_sha_was_shipped "$(file_sha "$target")" || skill_blob_in_clone_history "$target"
}

skill_left_alone() {
  local target="$SKILL_DIR/SKILL.md"
  [ -f "$target" ] && [ ! -L "$target" ] || return 0
  skill_is_a_shipped_copy && return 1
  if [ -n "$(skill_recorded_sha)" ]; then
    warn "skill: $target was changed since it was installed; left as is"
  else
    warn "skill: $target is not ours; left as is"
  fi
}

sync_skill() {
  local remote="$CLONE_DIR/skills/ctxGuard/SKILL.md" target="$SKILL_DIR/SKILL.md"
  [ -f "$remote" ] || return 0
  skill_left_alone && return 0
  cmp -s "$remote" "$target" && return 0
  warn "skill: outdated"
  OUTDATED=$((OUTDATED + 1))
  will_write || return 0
  cp "$remote" "$target"
  record_skill
  ok "skill: updated"; UPDATED=$((UPDATED + 1))
}

sync_skill

dashboard_manifest_sha() {
  [ -f "$DASHBOARD_MANIFEST" ] || return 0
  awk -v name="$1" '$2 == name {print $1}' "$DASHBOARD_MANIFEST"
}

record_dashboard_file() {
  local name=$1 staged
  mkdir -p "$(dirname "$DASHBOARD_MANIFEST")"
  staged=$(mktemp)
  if [ -f "$DASHBOARD_MANIFEST" ]; then
    awk -v name="$name" '$2 != name' "$DASHBOARD_MANIFEST" > "$staged"
  fi
  printf '%s  %s\n' "$(file_sha "$DASHBOARD_DIR/$name")" "$name" >> "$staged"
  mv -f "$staged" "$DASHBOARD_MANIFEST"
}

dashboard_file_is_ours() {
  local name=$1 target="$DASHBOARD_DIR/$1" recorded
  [ -f "$target" ] || return 1
  recorded=$(dashboard_manifest_sha "$name")
  if [ -n "$recorded" ] && [ "$(file_sha "$target")" = "$recorded" ]; then
    return 0
  fi
  [ -f "$CLONE_DIR/dashboard/$name" ] && cmp -s "$target" "$CLONE_DIR/dashboard/$name"
}

DASHBOARD_SERVER_UPDATED=false

sync_dashboard_file() {
  local file=$1 target="$DASHBOARD_DIR/$1" before=$UPDATED
  if [ -f "$target" ] && ! dashboard_file_is_ours "$file"; then
    warn "dashboard/$file: $target exists and is not ours; left as is"
    return 0
  fi
  sync_file "$CLONE_DIR/dashboard/$file" "$target" 644 "dashboard/$file"
  [ "$file" = server.py ] && [ "$UPDATED" -gt "$before" ] && DASHBOARD_SERVER_UPDATED=true
  if ! $CHECK_ONLY && ! $DRY_RUN && [ -f "$target" ]; then
    record_dashboard_file "$file"
  fi
}

escape_ere() {
  printf '%s' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g'
}

tray_recorded_app() {
  local manifest="$STATE_DIR/installed-tray.sha256"
  [ -f "$manifest" ] && head -n 1 "$manifest" | sed 's/^[^ ]*  //'
}

tray_running_pattern() {
  local app apps="" recorded
  recorded=$(tray_recorded_app || true)
  for app in "$recorded" "$HOME/Applications/CtxGuard.app" "/Applications/CtxGuard.app"; do
    [ -n "$app" ] || continue
    apps="${apps:+$apps|}$(escape_ere "$app")"
  done
  printf '^(%s)/Contents/MacOS/ctx-guard-desktop' "$apps"
}

tray_is_running() {
  if command -v dashboard_on_windows >/dev/null 2>&1 && dashboard_on_windows; then
    MSYS_NO_PATHCONV=1 tasklist /NH /FO CSV 2>/dev/null | grep -qi '"CtxGuard.exe"'
    return $?
  fi
  pgrep -f "$(tray_running_pattern)" >/dev/null 2>&1
}

restart_dashboard_server() {
  $DASHBOARD_SERVER_UPDATED || return 0
  load_dashboard_restart || return 0
  dashboard_stop_for_upgrade
  if tray_is_running; then
    dashboard_finish_restart true
  else
    dashboard_finish_restart false
  fi
}

load_dashboard_restart() {
  declare -f dashboard_stop_for_upgrade >/dev/null && return 0
  [ -f "$CLONE_DIR/scripts/dashboard-restart.sh" ] || return 1
  source "$CLONE_DIR/scripts/dashboard-restart.sh"
}

for file in "${DASHBOARD_FILES[@]}"; do
  sync_dashboard_file "$file"
done
restart_dashboard_server

RUST_KEY_FILE="$HOME/.claude/context-guard/rust-binaries.key"

rust_sources_changed() {
  local key
  [ -x "$CLONE_DIR/scripts/rust-key.sh" ] || return 1
  key=$("$CLONE_DIR/scripts/rust-key.sh" "$CLONE_DIR" 2>/dev/null) || return 1
  [ "$(cat "$RUST_KEY_FILE" 2>/dev/null || true)" != "$key" ]
}

if rust_sources_changed; then
  warn "compiled hooks: outdated"
  OUTDATED=$((OUTDATED + 1))
fi

PYTHON_CANDIDATES=(python3.14 python3.13 python3.12 python3.11 python3.10 python3)
is_windows && PYTHON_CANDIDATES+=(python)

MACOS_PYTHON_STUB="${CTX_GUARD_MACOS_PYTHON_STUB:-/usr/bin/python3}"

resolve_link() {
  local path=$1 target hops=0 dir
  while [ -L "$path" ] && [ "$hops" -lt 40 ]; do
    target=$(readlink "$path") || break
    case "$target" in
      /*) path=$target ;;
      *) path="${path%/*}/$target" ;;
    esac
    hops=$((hops + 1))
  done
  case "$path" in
    */*) dir=$(cd -P "${path%/*}" 2>/dev/null && pwd -P) || { printf '%s\n' "$path"; return 0; } ;;
    *) printf '%s\n' "$path"; return 0 ;;
  esac
  printf '%s/%s\n' "${dir%/}" "${path##*/}"
}

developer_tools_missing() {
  command -v xcode-select >/dev/null 2>&1 || return 1
  local dir
  dir=$(xcode-select -p 2>/dev/null) || return 0
  [ -d "$dir" ] || return 0
  return 1
}

is_macos_python_stub() {
  local resolved
  resolved=$(command -v "$1" 2>/dev/null) || return 1
  [ "$(resolve_link "$resolved")" = "$(resolve_link "$MACOS_PYTHON_STUB")" ] || return 1
  developer_tools_missing
}

# The hooks need Python 3.10 or newer (Path.write_text takes newline= from 3.10 on).
# An older candidate is skipped here instead of failing later at run time.
python_new_enough() {
  "$1" -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)' >/dev/null 2>&1
}

# Machines that installed Python without "Add python.exe to PATH" have only the
# py launcher; py -3 picks the newest Python 3 the launcher knows about.
windows_py_launcher() {
  is_windows || return 1
  command -v py >/dev/null 2>&1 || return 1
  py -3 -c 'import sys; raise SystemExit(0 if sys.version_info >= (3, 10) else 1)' >/dev/null 2>&1 || return 1
  local path
  path=$(py -3 -c 'import sys; print(getattr(sys, "_base_executable", "") or sys.executable)' 2>/dev/null) || return 1
  [ -n "$path" ] || return 1
  mixed_path "$path"
}

real_interpreter() {
  local path
  path=$("$1" -c 'import sys; print(getattr(sys, "_base_executable", "") or sys.executable)' 2>/dev/null) || return 1
  [ -n "$path" ] || return 1
  if is_windows; then mixed_path "$path"; else printf '%s\n' "$path"; fi
}

recorded_python() {
  local recorded
  recorded=$(head -n 1 "$HOME/.claude/context-guard/python" 2>/dev/null) || return 1
  [ -n "$recorded" ] && [ -x "$recorded" ] && ! is_macos_python_stub "$recorded" && echo "$recorded"
}

newest_python() {
  local candidate path
  for candidate in "${PYTHON_CANDIDATES[@]}"; do
    command -v "$candidate" >/dev/null 2>&1 || continue
    ! is_macos_python_stub "$candidate" || continue
    python_new_enough "$candidate" || continue
    path=$(real_interpreter "$candidate") || continue
    [ -x "$path" ] && { echo "$path"; return 0; }
  done
  windows_py_launcher
}

choose_python() {
  if [ -n "${CTX_GUARD_PYTHON:-}" ]; then
    python_new_enough "$CTX_GUARD_PYTHON" || return 1
    real_interpreter "$CTX_GUARD_PYTHON"
  else
    recorded_python || newest_python
  fi
}

helper_backs_up_settings() {
  grep -q "BACKUP_KEEP" "$1" 2>/dev/null
}

backup_settings_for_old_helper() {
  [ -f "$SETTINGS_FILE" ] || return 0
  helper_backs_up_settings "$HOOKS_DIR/ctx_guard_settings.py" && return 0
  cp "$SETTINGS_FILE" "${SETTINGS_FILE}.bak.$(date +%s)"
}

settings_tool() {
  local python_bin=$1 module=$2 status
  local binary="$HOME/.claude/scripts/bin/ctx-guard-settings"
  shift 2
  if { [ -z "$python_bin" ] || [ "${CTX_GUARD_COMPILED:-}" != off ]; } && [ -x "$binary" ]; then
    status=0
    "$binary" "$@" || status=$?
    [ "$status" -eq 126 ] || [ "$status" -eq 127 ] || return "$status"
  fi
  [ -n "$python_bin" ] || return 127
  "$python_bin" "$module" "$@"
}

UPDATE_PYTHON=$(choose_python) || UPDATE_PYTHON=""

compiled_only() {
  [ -z "$UPDATE_PYTHON" ] && [ -z "${CTX_GUARD_PYTHON:-}" ]
}

record_python() {
  mkdir -p "$HOME/.claude/context-guard"
  printf '%s\n' "$UPDATE_PYTHON" > "$HOME/.claude/context-guard/python"
}

report_rewire() {
  case "$1" in
    0) ok "settings.json hook entries refreshed (a changed file is backed up first)" ;;
    127) warn "No python3 and no ctx-guard-settings binary found, so settings.json was not refreshed" ;;
    *) warn "settings.json does not parse, so new hooks (bash-budget, output-budget) are NOT wired; fix it and run update.sh again" ;;
  esac
}

hook_left_alone() {
  [ -e "$HOOKS_DIR/$1" ] && ! links_into_brew_hooks "$1" && ! hook_may_be_replaced "$1"
}

kept_hook_names() {
  local hook kept=""
  for hook in ${HOOK_NAMES[@]+"${HOOK_NAMES[@]}"}; do
    hook_left_alone "$hook" && kept="$kept $hook"
  done
  printf '%s' "${kept# }"
}

rewire_settings() {
  local status=0
  if [ -z "$UPDATE_PYTHON" ] && ! compiled_only; then
    warn "No usable python3 found, so settings.json was not refreshed"
    return 0
  fi
  record_python
  if [ -n "$UPDATE_PYTHON" ] && [ ! -f "$HOOKS_DIR/ctx_guard_settings.py" ]; then
    warn "ctx_guard_settings.py missing; run install.sh to wire new hooks into settings.json"
    return 0
  fi
  backup_settings_for_old_helper
  CTX_GUARD_KEEP_HOOKS=$(kept_hook_names) settings_tool "$UPDATE_PYTHON" "$HOOKS_DIR/ctx_guard_settings.py" "$SETTINGS_FILE" "$HOOKS_DIR" "$UPDATE_PYTHON" || status=$?
  report_rewire "$status"
}

missing_compiled_hooks() {
  local binary missing=()
  for binary in "${RUST_BINARIES[@]}"; do
    rust_is_ours "$binary" || missing+=("$binary")
  done
  echo "${missing[*]:-}"
}

gh_source_hint() {
  if is_windows; then
    echo "winget install GitHub.cli"
  else
    echo "brew install gh, or your package manager"
  fi
}

python_source_hint() {
  if is_windows; then
    echo "https://www.python.org/downloads/windows/, ticking \"Add python.exe to PATH\""
  else
    echo "brew install python3, or your package manager"
  fi
}

compiled_fix_choices() {
  echo "sign in to GitHub with gh auth login so the prebuilt hooks can be checked (get gh with: $(gh_source_hint)), install Python 3 ($(python_source_hint)), or install Rust (https://rustup.rs). CTX_GUARD_ALLOW_UNVERIFIED=1 uses the prebuilt hooks without the check"
}

require_compiled_hooks() {
  local missing
  compiled_only || return 0
  missing=$(missing_compiled_hooks)
  [ -n "$missing" ] || return 0
  echo -e "${RED}[FAIL]${NC} Python 3 was not found and these compiled hooks could not be installed: $missing. settings.json was left as is. Do one of these, then run update.sh again: $(compiled_fix_choices)" >&2
  exit 1
}

load_rust_helpers() {
  [ -f "$CLONE_DIR/scripts/rust-binaries.sh" ] || return 1
  declare -f rust_write_release >/dev/null && return 0
  RUST_PYTHON=$UPDATE_PYTHON
  export RUST_PYTHON
  source "$CLONE_DIR/scripts/rust-binaries.sh"
}

refresh_rust_binaries() {
  load_rust_helpers || return 0
  if rust_cargo_too_old; then
    warn "$(rust_old_cargo_note); only prebuilt hooks can be installed, otherwise the Python hooks run"
  elif ! rust_cargo_available; then
    info "cargo not found, so only prebuilt hooks can be installed; otherwise the Python hooks run"
  fi
  local dashboard_before
  dashboard_before=$(compiled_dashboard_sha)
  rust_refresh_binaries
  require_compiled_hooks
  restart_changed_compiled_dashboard "$dashboard_before"
}

compiled_dashboard_sha() {
  local binary
  binary="$HOME/.claude/scripts/bin/$(rust_file ctx-guard-dashboard)"
  [ -f "$binary" ] && file_sha "$binary"
  return 0
}

restart_changed_compiled_dashboard() {
  [ "$(compiled_dashboard_sha)" != "$1" ] || return 0
  DASHBOARD_SERVER_UPDATED=true
  restart_dashboard_server
}

bin_script_source() {
  if compiled_only && [ "$1" = ctx-guard ]; then
    echo "$CLONE_DIR/bin/ctx-guard-no-python"
  else
    echo "$CLONE_DIR/bin/$1"
  fi
}

for script in shrink claude-roomy ctx-guard; do
  sync_file "$(bin_script_source "$script")" "$BIN_DIR/$script" 755 "$script"
done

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
  if [ -f "$old" ] && grep -qE 'claude-ctx-guard|ctx_guard|context-guard' "$old"; then
    rm -f "$old"
    ok "Removed old mlx-signal-collector (feature was removed)"
  fi
  remove_old_signal_files
}

refresh_version_file() {
  [ -f "$CLONE_DIR/scripts/version-file.sh" ] || return 0
  source "$CLONE_DIR/scripts/version-file.sh"
  write_version_file "$CLONE_DIR"
}

if ! $CHECK_ONLY && ! $DRY_RUN; then
  remove_old_mlx_collector
  refresh_version_file
fi

record_compiled_release() {
  load_rust_helpers || return 0
  rust_write_release
}

if [ $OUTDATED -gt 0 ] && ! $CHECK_ONLY && ! $DRY_RUN; then
  refresh_rust_binaries
  rewire_settings
fi

if ! $CHECK_ONLY && ! $DRY_RUN; then
  record_compiled_release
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