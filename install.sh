#!/usr/bin/env bash
# claude-ctx-guard installer
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/main/install.sh | bash
#   ./install.sh                    # interactive (asks which features to enable)
#   ./install.sh --non-interactive  # defaults: hooks only
#   ./install.sh --verify           # run test suite against installed copy
#   ./install.sh --uninstall        # remove hooks and hook config; state is moved aside
#   ./install.sh --uninstall --purge  # same, and delete the state directory
#   ./install.sh --no-path          # do not add ~/.claude/scripts/bin to PATH in the shell rc file

set -euo pipefail

REPO_URL="https://github.com/dimcher/claude-ctx-guard.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
BIN_DIR="$HOME/.claude/scripts/bin"
DASHBOARD_DIR="$HOME/.claude/scripts/dashboard"
DASHBOARD_FILES=(server.py index.html dist/main.js dist/main.js.map)
CORE_HOOKS=(idle-compact context-guard context-guard-filter ctxwarn bash-budget output-budget calibrate-thresholds health-dashboard context-base)
BIN_SCRIPTS=(shrink claude-roomy ctx-guard)
SHARED_FILES=(ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py ctx_guard_compact_points.py ctx_guard_log.py claude-ctx-guard-config)
PYTHON_BIN=""
STATE_DIR="$HOME/.claude/context-guard"
SIGNALS_DIR="$STATE_DIR/signals"
SETTINGS_FILE="$HOME/.claude/settings.json"
HOOK_MANIFEST="$STATE_DIR/installed-hooks.sha256"
DASHBOARD_MANIFEST="$STATE_DIR/installed-dashboard.sha256"
SMART_COMPACT_LINE='^[[:space:]]*(export[[:space:]]+)?SMART_COMPACT[A-Za-z0-9_]*([[:space:]]*=|[[:space:]]*$)'
CLONE_FETCHED=false
LEGACY_WIRED=false
LAUNCHD_PLIST="$HOME/Library/LaunchAgents/com.claude.mlx-signal-collector.plist"
CLONE_DIR=$(mktemp -d)/claude-ctx-guard

# Colors
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[0;33m'
CYAN='\033[0;36m'
NC='\033[0m'

info()  { echo -e "${CYAN}[INFO]${NC} $*"; }
ok()    { echo -e "${GREEN}[OK]${NC} $*"; }
warn()  { echo -e "${YELLOW}[WARN]${NC} $*"; }
fail()  { echo -e "${RED}[FAIL]${NC} $*"; exit 1; }

# Spinner: shows an animated indicator while a long-running command executes.
# Usage: with_spinner "message" command arg1 arg2 ...
# Features: trap save/restore, signal re-raise, ANSI line clear, UTF-8/ASCII
# fallback, elapsed time after 10s, || true guards on cleanup.
with_spinner() {
    local msg="$1"; shift
    local delay=0.1
    local pid=""
    local spin_chars

    # UTF-8 detection with ASCII fallback for curl|bash in non-UTF-8 locales
    if [[ "${LANG:-}" == *UTF* ]] || [[ "${LC_ALL:-}" == *UTF* ]] || [[ "${LC_CTYPE:-}" == *UTF* ]]; then
        spin_chars='⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏'
    else
        spin_chars='/-\|'
    fi

    if [ -t 1 ]; then
        printf "${CYAN}[INFO]${NC} %s " "$msg"
        (
            local i=0 start=$SECONDS
            local len=${#spin_chars}
            while true; do
                local ch="${spin_chars:$((i % len)):1}"
                local elapsed=$(( SECONDS - start ))
                if [ "$elapsed" -gt 10 ]; then
                    printf "\r${CYAN}[INFO]${NC} %s %s (%ds)" "$msg" "$ch" "$elapsed"
                else
                    printf "\r${CYAN}[INFO]${NC} %s %s" "$msg" "$ch"
                fi
                sleep "$delay" 2>/dev/null || return 0
                i=$((i + 1))
            done
        ) < /dev/null &
        pid=$!

        # Save previous traps so we can restore them after cleanup
        local prev_int prev_term
        prev_int=$(trap -p INT)
        prev_term=$(trap -p TERM)

        # On INT/TERM: kill spinner, clean up, then re-raise the signal
        trap 'kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; printf "\r\033[K"; eval "$prev_int"; eval "$prev_term"; trap - INT TERM; kill -$$ "$BASH_COMMAND" 2>/dev/null || kill -INT $$' INT TERM
    else
        info "$msg"
    fi

    local rc=0
    "$@" || rc=$?

    if [ -n "$pid" ]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
        # Restore previous traps instead of clearing them
        eval "$prev_int" 2>/dev/null || true
        eval "$prev_term" 2>/dev/null || true
        # Clear spinner line using ANSI escape (no tput dependency)
        printf "\r\033[K" || true
    fi

    return $rc
}

# ─── Pre-flight checks ───────────────────────────────────────────────

preflight() {
    info "Running pre-flight checks..."

    command -v python3 >/dev/null 2>&1 || fail "Python 3 is required but not found. Install via: brew install python3"
    ok "Python 3 found: $(python3 --version)"
    resolve_python

    if ! command -v git >/dev/null 2>&1; then
        fail "git is required but not found."
    fi
    ok "git found"

    # iTerm2 check (optional — hooks work without it, just can't auto-type /compact)
    if [ -d "/Applications/iTerm.app" ]; then
        ok "iTerm2 detected (auto-compact typing enabled)"
    else
        warn "iTerm2 not found — idle-compact will log 'no-tty' instead of typing /compact"
    fi
}

# ─── Interactive feature selection ───────────────────────────────────

INTERACTIVE=false
VERIFY_ONLY=false
UNINSTALL=false
PURGE=false
WITH_SKILL=false
ADD_PATH=true
[ "${CTX_GUARD_NO_PATH:-}" = 1 ] && ADD_PATH=false
PATH_RC=""
PATH_LINE='if [ -d "$HOME/.claude/scripts/bin" ]; then export PATH="$HOME/.claude/scripts/bin:$PATH"; fi'

parse_args() {
    for arg in "$@"; do
        case "$arg" in
            --interactive)     INTERACTIVE=true ;;
            --non-interactive) INTERACTIVE=false ;;
            --with-mlx|--smart-observe) warn "$arg was removed (smart score and MLX are gone), ignoring it" ;;
            --with-skill)      WITH_SKILL=true ;;
            --verify)          VERIFY_ONLY=true ;;
            --uninstall)       UNINSTALL=true ;;
            --purge)           PURGE=true ;;
            --no-path)         ADD_PATH=false ;;
            *)                 warn "Unknown argument: $arg" ;;
        esac
    done
}

interactive_setup() {
    if ! $INTERACTIVE; then
        info "Installing hooks with defaults (use --interactive for feature selection)"
        return
    fi

    echo ""
    echo -e "${CYAN}=== Claude Auto-Compact Installer ===${NC}"
    echo ""

    # Threshold presets (only for fresh installs)
    if [ ! -f "$STATE_DIR/config.json" ]; then
        echo ""
        echo "Threshold preset:"
        echo " 1) Conservative — compact later, preserve more context"
        echo " 2) Balanced — sensible defaults (recommended)"
        echo " 3) Aggressive — compact early, keep context lean"
        echo " 4) Skip — use defaults, configure later with claude-ctx-guard-config"
        read -rp "Choose [1-4, default 2]: " preset_choice
        case "${preset_choice:-2}" in
            1) write_config '{"idle_compact_tokens":80000,"idle_compact_ceiling":150000,"idle_compact_cache_ratio":0.90,"idle_compact_wait":600}' ;;
            3) write_config '{"idle_compact_tokens":40000,"idle_compact_ceiling":80000,"idle_compact_cache_ratio":0.75,"idle_compact_wait":120}' ;;
            4) info "Skipping threshold config. Run 'claude-ctx-guard-config wizard' later." ;;
            *) info "Using balanced defaults." ;;
        esac
    else
        info "Existing config.json found — skipping preset selection."
    fi

    echo ""
}

write_config() {
    mkdir -p "$STATE_DIR"
    echo "$1" | python3 -c "import json,sys; d=json.load(sys.stdin); json.dump(d,open('$STATE_DIR/config.json','w'),indent=2)"
    ok "Wrote threshold config to $STATE_DIR/config.json"
}

PYTHON_CANDIDATES=(python3.14 python3.13 python3.12 python3.11 python3.10 python3)

real_interpreter() {
    "$1" -c 'import sys; print(getattr(sys, "_base_executable", "") or sys.executable)' 2>/dev/null
}

newest_python() {
    local candidate path
    for candidate in "${PYTHON_CANDIDATES[@]}"; do
        command -v "$candidate" >/dev/null 2>&1 || continue
        path=$(real_interpreter "$candidate") || continue
        [ -x "$path" ] && { echo "$path"; return 0; }
    done
    return 1
}

resolve_python() {
    if [ -n "${CTX_GUARD_PYTHON:-}" ]; then
        PYTHON_BIN=$(real_interpreter "$CTX_GUARD_PYTHON") || PYTHON_BIN=""
    else
        PYTHON_BIN=$(newest_python) || PYTHON_BIN=""
    fi
    [ -x "$PYTHON_BIN" ] || fail "Could not resolve a python3 interpreter path (got '$PYTHON_BIN')"
    mkdir -p "$STATE_DIR"
    printf '%s\n' "$PYTHON_BIN" > "$STATE_DIR/python"
    if [ -n "${VIRTUAL_ENV:-}" ]; then
        warn "A virtualenv is active; hooks will use its base interpreter $PYTHON_BIN"
    fi
    ok "Hooks will run with $PYTHON_BIN"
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
    local name="$1" staged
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

matches_clone() {
    [ -f "$CLONE_DIR/hooks/$1" ] && cmp -s "$CLONE_DIR/hooks/$1" "$HOOKS_DIR/$1"
}

links_into_brew_hooks() {
    local target
    target=$(readlink "$HOOKS_DIR/$1" 2>/dev/null) || return 1
    case "$target" in
        */claude-ctx-guard/*libexec/hooks/"$1") return 0 ;;
    esac
    return 1
}

hook_is_ours() {
    [ -f "$HOOKS_DIR/$1" ] && { matches_manifest "$1" || matches_clone "$1" || links_into_brew_hooks "$1"; }
}

manifest_complete() {
    local name
    [ -f "$HOOK_MANIFEST" ] || return 1
    for name in "${CORE_HOOKS[@]}"; do
        [ -n "$(manifest_sha "$name")" ] || return 1
    done
}

legacy_install_wired() {
    ! manifest_complete && [ -f "$SETTINGS_FILE" ] && grep -qF "$HOOKS_DIR/context-guard" "$SETTINGS_FILE"
}

detect_legacy_install() {
    if legacy_install_wired; then
        LEGACY_WIRED=true
    fi
}

hook_is_replaceable() {
    hook_is_ours "$1" || $LEGACY_WIRED
}

looks_like_old_mlx_collector() {
    grep -qE 'claude-ctx-guard|ctx_guard|context-guard' "$1" 2>/dev/null
}

remove_owned_file() {
    local name="$1"
    [ -e "$HOOKS_DIR/$name" ] || [ -L "$HOOKS_DIR/$name" ] || return 0
    if hook_is_replaceable "$name"; then
        rm -f "$HOOKS_DIR/$name"
        ok "Removed $name"
    else
        warn "$HOOKS_DIR/$name is not what we installed; left as is"
    fi
}

# ─── Uninstall ────────────────────────────────────────────────────────

settings_module() {
    local candidate
    for candidate in "$HOOKS_DIR/ctx_guard_settings.py" "$(dirname "$0")/hooks/ctx_guard_settings.py"; do
        if [ -f "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

remove_settings_entries() {
    local module
    if module=$(settings_module); then
        if python3 "$module" --remove "$SETTINGS_FILE" "$HOOKS_DIR"; then
            ok "Removed hook entries from settings.json (backup saved next to it)"
        else
            warn "settings.json does not parse, so it was left as is; remove the claude-ctx-guard hook entries by hand"
        fi
    else
        warn "ctx_guard_settings.py not found; remove the claude-ctx-guard hook entries from $SETTINGS_FILE by hand"
    fi
}

remove_shared_files() {
    local file hook
    for file in "${SHARED_FILES[@]}"; do
        remove_owned_file "$file"
    done
    rm -f "$HOOKS_DIR"/__pycache__/ctx_guard_*.pyc
    for hook in "${CORE_HOOKS[@]}" mlx-signal-collector; do
        rm -f "$HOOKS_DIR/__pycache__/${hook}"cpython-*.pyc
    done
    rmdir "$HOOKS_DIR/__pycache__" 2>/dev/null || true
    rm -rf "$HOOKS_DIR/.ctxwarn-state"
}

remove_hook_scripts() {
    local hook
    for hook in "${CORE_HOOKS[@]}"; do
        remove_owned_file "$hook"
    done
}

remove_dashboard_files() {
    local file target
    for file in "${DASHBOARD_FILES[@]}"; do
        target="$DASHBOARD_DIR/$file"
        if dashboard_file_is_ours "$file"; then
            rm -f "$target"
            forget_dashboard_file "$file"
        fi
    done
    rm -rf "$DASHBOARD_DIR/__pycache__"
    rmdir "$DASHBOARD_DIR/dist" "$DASHBOARD_DIR" 2>/dev/null || true
}

remove_bin_scripts() {
    local script
    for script in "${BIN_SCRIPTS[@]}"; do
        if [ -f "$BIN_DIR/$script" ] && grep -q "claude-ctx-guard" "$BIN_DIR/$script"; then
            rm "$BIN_DIR/$script"
            ok "Removed $script"
        fi
    done
}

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

fetch_uninstall_clone() {
    if clone_release "$CLONE_DIR" 2>/dev/null; then
        CLONE_FETCHED=true
    fi
}

state_dir_is_safe_to_move() {
    case "$STATE_DIR" in
        ""|"/"|"$HOME"|"$HOME/") return 1 ;;
    esac
    [ "$(basename "$STATE_DIR")" = "context-guard" ] && [ -d "$STATE_DIR" ] && [ ! -L "$STATE_DIR" ]
}

retire_state_dir() {
    [ -e "$STATE_DIR" ] || return 0
    if ! state_dir_is_safe_to_move; then
        warn "State directory $STATE_DIR looks unusual; left as is"
        return 0
    fi
    if $PURGE; then
        rm -rf -- "$STATE_DIR"
        ok "Deleted state directory ($STATE_DIR)"
        return 0
    fi
    local backup
    backup="$STATE_DIR.removed-$(date +%Y%m%d%H%M%S)"
    mv "$STATE_DIR" "$backup"
    ok "Moved state directory (config, logs, learned data) to $backup; delete it by hand or use --purge"
}

backup_file() {
    local file="$1" backup
    backup=$(mktemp "$file.bak.$(date +%s).XXXXXX") || return 1
    cp -p "$file" "$backup"
}

clean_rc_file() {
    local rc="$1" kept
    [ -f "$rc" ] && grep -Eq "$SMART_COMPACT_LINE" "$rc" || return 0
    backup_file "$rc"
    kept=$(mktemp)
    grep -Ev "$SMART_COMPACT_LINE" "$rc" > "$kept" || true
    cat "$kept" > "$rc"
    rm -f "$kept"
    ok "Removed SMART_COMPACT from $rc (backup saved next to it)"
}

shell_rc_file() {
    case "$(basename "${SHELL:-}")" in
        zsh) echo "${ZDOTDIR:-$HOME}/.zshrc" ;;
        bash)
            if [ "$(uname)" = Darwin ]; then
                bash_login_file
            else
                echo "$HOME/.bashrc"
            fi
            ;;
        *) return 1 ;;
    esac
}

bash_login_file() {
    local file
    for file in "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        if [ -f "$file" ]; then
            echo "$file"
            return 0
        fi
    done
    echo "$HOME/.bash_profile"
}

ends_without_newline() {
    [ -s "$1" ] && [ -n "$(tail -c 1 "$1")" ]
}

append_path_line() {
    local rc="$1"
    if [ -f "$rc" ]; then
        backup_file "$rc" || return 1
    fi
    if ends_without_newline "$rc"; then
        printf '\n' >> "$rc" || return 1
    fi
    printf '%s\n' "$PATH_LINE" >> "$rc"
}

rc_has_path_line() {
    [ -f "$1" ] && grep -qxF "$PATH_LINE" "$1"
}

add_bin_dir_to_path() {
    local rc
    $ADD_PATH || return 0
    bin_dir_on_path && return 0
    rc=$(shell_rc_file) || return 0
    if rc_has_path_line "$rc"; then
        PATH_RC="$rc"
        return 0
    fi
    if ! append_path_line "$rc" 2>/dev/null; then
        warn "Could not add $BIN_DIR to PATH in $rc; add the line below yourself"
        return 0
    fi
    PATH_RC="$rc"
    ok "Added $BIN_DIR to PATH in $rc (backup saved next to it)"
}

strip_path_line() {
    local rc="$1" kept
    backup_file "$rc" || return 1
    kept=$(mktemp) || return 1
    grep -vxF "$PATH_LINE" "$rc" > "$kept"
    cat "$kept" > "$rc" || { rm -f "$kept"; return 1; }
    rm -f "$kept"
}

remove_path_line() {
    local rc="$1"
    rc_has_path_line "$rc" || return 0
    if ! strip_path_line "$rc" 2>/dev/null; then
        warn "Could not remove the ctx-guard PATH line from $rc; remove it yourself"
        return 0
    fi
    ok "Removed the ctx-guard PATH line from $rc (backup saved next to it)"
}

remove_path_lines() {
    local rc
    for rc in "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile"; do
        remove_path_line "$rc"
    done
}

clean_shell_profiles() {
    local rc
    for rc in "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile"; do
        clean_rc_file "$rc"
    done
}

remove_skill() {
    local skill_dir="$HOME/.claude/skills/ctxGuard"
    if [ -d "$skill_dir" ]; then
        rm -rf "$skill_dir"
        ok "Removed /ctxGuard skill ($skill_dir)"
    fi
}

do_uninstall() {
    info "Uninstalling claude-ctx-guard..."
    detect_legacy_install
    fetch_uninstall_clone
    remove_hook_scripts
    remove_bin_scripts
    remove_dashboard_files
    remove_compiled_hooks
    remove_old_mlx
    if [ -f "$SETTINGS_FILE" ]; then
        remove_settings_entries
    fi
    remove_shared_files
    retire_state_dir
    remove_tray_app
    remove_skill
    clean_shell_profiles
    remove_path_lines
    rm -rf "$(dirname "$CLONE_DIR")"
    echo ""
    ok "Uninstall complete. Restart Claude Code to apply."
    exit 0
}

remove_old_mlx() {
    if [ -f "$LAUNCHD_PLIST" ]; then
        launchctl unload "$LAUNCHD_PLIST" 2>/dev/null || true
        rm -f "$LAUNCHD_PLIST"
        ok "Removed old MLX launchd agent"
    fi
    if [ -f "$HOOKS_DIR/mlx-signal-collector" ] && looks_like_old_mlx_collector "$HOOKS_DIR/mlx-signal-collector"; then
        rm -f "$HOOKS_DIR/mlx-signal-collector"
        ok "Removed old mlx-signal-collector"
    fi
    rm -f "$STATE_DIR/signals/mlx.json" "$STATE_DIR/signals/idle_compact.json"
}

# ─── Clone repo ───────────────────────────────────────────────────────

clone_repo() {
    local err_file
    err_file=$(mktemp)
    with_spinner "Cloning repository..." clone_release "$CLONE_DIR" 2>"$err_file" \
        || { cat "$err_file" >&2; rm -f "$err_file"; fail "Failed to clone $REPO_URL"; }
    rm -f "$err_file"
    ok "Repository cloned"
}

# ─── Install hooks ────────────────────────────────────────────────────

install_hook_file() {
    local name="$1" mode="$2" target="$HOOKS_DIR/$1"
    if [ -e "$target" ] && ! hook_is_replaceable "$name"; then
        warn "$target exists and is not ours; left as is"
        return 0
    fi
    [ -L "$target" ] && rm -f "$target"
    cp "$CLONE_DIR/hooks/$name" "$target"
    chmod "$mode" "$target"
    record_hook "$name"
}

install_hooks() {
    info "Installing hook scripts..."
    mkdir -p "$HOOKS_DIR"
    local module hook
    for module in ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py ctx_guard_compact_points.py ctx_guard_log.py; do
        install_hook_file "$module" 644
    done
    for hook in "${CORE_HOOKS[@]}"; do
        install_hook_file "$hook" 755
    done
    install_hook_file claude-ctx-guard-config 755
    ok "Core hooks installed"
    install_bin_scripts
}

install_bin_scripts() {
    mkdir -p "$BIN_DIR"
    local script
    for script in "${BIN_SCRIPTS[@]}"; do
        if [ -f "$BIN_DIR/$script" ] && ! grep -q "claude-ctx-guard" "$BIN_DIR/$script"; then
            warn "$BIN_DIR/$script exists and is not ours; left as is"
            continue
        fi
        cp "$CLONE_DIR/bin/$script" "$BIN_DIR/"
        chmod 755 "$BIN_DIR/$script"
    done
    ok "Helper scripts installed to $BIN_DIR (shrink, claude-roomy, ctx-guard)"
    install_dashboard_files
}

dashboard_manifest_sha() {
    [ -f "$DASHBOARD_MANIFEST" ] || return 0
    awk -v name="$1" '$2 == name {print $1}' "$DASHBOARD_MANIFEST"
}

write_dashboard_manifest_entry() {
    local name="$1" sha="$2" staged
    mkdir -p "$(dirname "$DASHBOARD_MANIFEST")"
    staged=$(mktemp)
    if [ -f "$DASHBOARD_MANIFEST" ]; then
        awk -v name="$name" '$2 != name' "$DASHBOARD_MANIFEST" > "$staged"
    fi
    [ -n "$sha" ] && printf '%s  %s\n' "$sha" "$name" >> "$staged"
    if [ -s "$staged" ]; then
        mv -f "$staged" "$DASHBOARD_MANIFEST"
    else
        rm -f "$staged" "$DASHBOARD_MANIFEST"
    fi
}

record_dashboard_file() {
    write_dashboard_manifest_entry "$1" "$(file_sha "$DASHBOARD_DIR/$1")"
}

forget_dashboard_file() {
    write_dashboard_manifest_entry "$1" ""
}

dashboard_file_is_ours() {
    local name="$1" target="$DASHBOARD_DIR/$1" recorded
    [ -f "$target" ] || return 1
    recorded=$(dashboard_manifest_sha "$name")
    if [ -n "$recorded" ] && [ "$(file_sha "$target")" = "$recorded" ]; then
        return 0
    fi
    [ -f "$CLONE_DIR/dashboard/$name" ] && cmp -s "$target" "$CLONE_DIR/dashboard/$name"
}

install_dashboard_file() {
    local name="$1" source="$CLONE_DIR/dashboard/$1" target="$DASHBOARD_DIR/$1"
    if [ ! -f "$source" ]; then
        warn "dashboard/$name is missing from the download; the dashboard may not load"
        return 0
    fi
    if [ -f "$target" ] && ! dashboard_file_is_ours "$name"; then
        warn "$target exists and is not ours; left as is"
        return 0
    fi
    if ! { mkdir -p "$(dirname "$target")" && cp "$source" "$target" && chmod 644 "$target"; }; then
        warn "Could not install $target; the dashboard may not load"
        return 0
    fi
    record_dashboard_file "$name"
}

install_dashboard_files() {
    local file
    for file in "${DASHBOARD_FILES[@]}"; do
        install_dashboard_file "$file"
    done
    ok "Dashboard installed to $DASHBOARD_DIR (run: ctx-guard dashboard)"
}

# ─── Optional compiled Rust hooks ─────────────────────────────────────

load_rust_helpers() {
    [ -f "$CLONE_DIR/scripts/rust-binaries.sh" ] || return 1
    export RUST_PYTHON="${PYTHON_BIN:-python3}"
    source "$CLONE_DIR/scripts/rust-binaries.sh"
}

install_rust_filter() {
    if ! load_rust_helpers; then
        info "No compiled hook sources in this checkout — skipping"
        return 0
    fi
    info "Installing compiled hooks (${RUST_BINARIES[*]}): prebuilt from the release, else built with cargo..."
    rust_cargo_available || info "cargo not found — without a prebuilt release the Python hooks run. Install with: brew install rust"
    rust_refresh_binaries
}

remove_compiled_hooks() {
    if $CLONE_FETCHED && load_rust_helpers; then
        rust_remove_ours
    else
        warn "Could not fetch the repo, so compiled hooks in $BIN_DIR were left in place (they are no longer wired)"
    fi
}

# ─── Create state directories ────────────────────────────────────────

install_skill() {
    local skill_src="$CLONE_DIR/skills/ctxGuard/SKILL.md"
    local skill_dir="$HOME/.claude/skills/ctxGuard"
    local skill_target="$skill_dir/SKILL.md"

    if [ ! -f "$skill_src" ]; then
        warn "Skill file not found at $skill_src — skipping /ctxGuard skill installation"
        return
    fi

    info "Installing /ctxGuard skill..."
    mkdir -p "$skill_dir"

    if [ -L "$skill_target" ] || [ -f "$skill_target" ]; then
        rm -f "$skill_target"
    fi

    cp "$skill_src" "$skill_target"
    ok "/ctxGuard skill installed at $skill_dir"
}

create_dirs() {
    info "Creating state directories..."
    mkdir -p "$STATE_DIR/spill" "$SIGNALS_DIR" "$HOOKS_DIR/.ctxwarn-state"
    ok "State directories ready"
}

# ─── Tray app (macOS only) ───────────────────────────────────────────

TRAY_APP_NAME="CtxGuard.app"
TRAY_PLIST_NAME="com.ctxguard.tray.plist"
TRAY_INSTALL_DIR="/Applications"

remove_tray_app() {
 # macOS only
 if [ "$(uname)" != "Darwin" ]; then
 return
 fi

 info "Removing CtxGuard tray app..."

 # Stop running app
 pkill -f "$TRAY_APP_NAME" 2>/dev/null || true

 # Unload LaunchAgent
 local uid
 uid=$(id -u)
 launchctl bootout "gui/$uid/$TRAY_PLIST_NAME" 2>/dev/null || true

 # Remove plist
 local plist_dest="$HOME/Library/LaunchAgents/$TRAY_PLIST_NAME"
 if [ -f "$plist_dest" ]; then
 rm -f "$plist_dest"
 ok "Removed LaunchAgent plist"
 fi

 # Remove .app
 if [ -d "$TRAY_INSTALL_DIR/$TRAY_APP_NAME" ]; then
 rm -rf "${TRAY_INSTALL_DIR:?}/${TRAY_APP_NAME:?}"
 ok "Removed $TRAY_APP_NAME from $TRAY_INSTALL_DIR"
 fi
}

install_tray_app() {
    # macOS only
    if [ "$(uname)" != "Darwin" ]; then
        warn "Tray app installation skipped (macOS only)"
        return
    fi

    local plist_src="$CLONE_DIR/desktop/$TRAY_PLIST_NAME"
    local app_src="$CLONE_DIR/desktop/src-tauri/target/release/bundle/macos/$TRAY_APP_NAME"

    # Check if prebuilt .app exists in the clone; if not, skip gracefully
    if [ ! -d "$app_src" ]; then
        warn "Prebuilt $TRAY_APP_NAME not found in repo — skipping tray app installation"
        warn "Build it manually: cd desktop/src-tauri && cargo tauri build --bundles app"
        warn "Then run: ctx-guard tray install"
        return
    fi

    info "Installing CtxGuard tray app..."

    # Copy .app to /Applications
    if [ -d "$TRAY_INSTALL_DIR/$TRAY_APP_NAME" ]; then
        rm -rf "${TRAY_INSTALL_DIR:?}/${TRAY_APP_NAME:?}"
    fi
    cp -R "$app_src" "$TRAY_INSTALL_DIR/$TRAY_APP_NAME"
    ok "Installed $TRAY_APP_NAME to $TRAY_INSTALL_DIR"

    # Install LaunchAgent plist
    local plist_dest="$HOME/Library/LaunchAgents/$TRAY_PLIST_NAME"
    mkdir -p "$HOME/Library/LaunchAgents"
    cp "$plist_src" "$plist_dest"

    # Bootstrap with launchctl (unload first if already loaded)
    local uid
    uid=$(id -u)
    launchctl bootout "gui/$uid/$TRAY_PLIST_NAME" 2>/dev/null || true
    if launchctl bootstrap "gui/$uid" "$plist_dest" 2>/dev/null; then
        ok "LaunchAgent registered (auto-starts at login)"
    else
        warn "launchctl bootstrap failed — register manually: launchctl bootstrap gui/$uid $plist_dest"
    fi
}

# ─── Merge settings.json ─────────────────────────────────────────────

helper_backs_up_settings() {
    grep -q "BACKUP_KEEP" "$1" 2>/dev/null
}

backup_settings_for_old_helper() {
    [ -f "$SETTINGS_FILE" ] || return 0
    helper_backs_up_settings "$HOOKS_DIR/ctx_guard_settings.py" && return 0
    cp "$SETTINGS_FILE" "${SETTINGS_FILE}.bak.$(date +%s)"
}

merge_settings() {
    info "Configuring settings.json..."

    mkdir -p "$(dirname "$SETTINGS_FILE")"
    backup_settings_for_old_helper
    if ! "$PYTHON_BIN" "$HOOKS_DIR/ctx_guard_settings.py" "$SETTINGS_FILE" "$HOOKS_DIR" "$PYTHON_BIN"; then
        fail "settings.json was not changed: it does not parse as JSON. Fix it, then run the installer again"
    fi
    ok "settings.json updated (a changed file is backed up first)"
}

# ─── Self-verification ───────────────────────────────────────────────

dry_run_hooks() {
    local scratch
    scratch=$(mktemp -d)
    echo '{"notification_type":"idle_prompt","transcript_path":"/dev/null","session_id":"test"}' | \
        HOME="$scratch" "$PYTHON_BIN" "$HOOKS_DIR/idle-compact" 2>/dev/null || true
    echo '{"transcript_path":"/dev/null"}' | \
        HOME="$scratch" "$PYTHON_BIN" "$HOOKS_DIR/ctxwarn" 2>/dev/null || true
    rm -r "$scratch"
}

verify_install() {
    info "Verifying installation..."
    local errors=0

    # Check all hooks are executable
    for hook in "${CORE_HOOKS[@]}"; do
        if [ ! -x "$HOOKS_DIR/$hook" ]; then
            fail "Hook not executable: $HOOKS_DIR/$hook"
            ((errors++))
        fi
    done

    # Syntax check all hooks
    for hook in "${CORE_HOOKS[@]}"; do
        if [ -f "$HOOKS_DIR/$hook" ]; then
            if ! "$PYTHON_BIN" -m py_compile "$HOOKS_DIR/$hook" 2>/dev/null; then
                fail "Syntax error in $hook"
                ((errors++))
            fi
        fi
    done

    # Check settings.json has our hooks
    if [ -f "$SETTINGS_FILE" ]; then
        if ! "$PYTHON_BIN" -c "
import json
with open('$SETTINGS_FILE') as f: s = json.load(f)
hooks = s.get('hooks', {})
assert 'PreToolUse' in hooks, 'Missing PreToolUse'
assert 'PostToolUse' in hooks, 'Missing PostToolUse'
assert 'UserPromptSubmit' in hooks, 'Missing UserPromptSubmit'
assert 'Notification' in hooks, 'Missing Notification'
" 2>/dev/null; then
            fail "settings.json missing hook entries"
            ((errors++))
        fi
    else
        fail "settings.json not found"
        ((errors++))
    fi

    # Check state directories
    for dir in "$STATE_DIR" "$SIGNALS_DIR"; do
        if [ ! -d "$dir" ]; then
            fail "Missing directory: $dir"
            ((errors++))
        fi
    done

    dry_run_hooks

    # Run test suite if available
    if [ -d "$CLONE_DIR/tests" ]; then
        info "Running test suite..."
        if "$PYTHON_BIN" -m unittest discover -s "$CLONE_DIR/tests" -v 2>&1; then
            ok "All tests passed"
        else
            warn "Some tests failed"
        fi
    fi

    if [ $errors -eq 0 ]; then
        ok "Installation verified successfully"
    else
        fail "$errors verification check(s) failed"
    fi
}

# ─── Summary ─────────────────────────────────────────────────────────

installed_version() {
    # Prefer explicit VERSION file (set by release tooling / Homebrew formula)
    if [ -f "$CLONE_DIR/VERSION" ]; then
        cat "$CLONE_DIR/VERSION"
    # Fall back to latest git tag if available
    elif command -v git >/dev/null 2>&1 && [ -d "$CLONE_DIR/.git" ]; then
        local tag
        tag=$(git -C "$CLONE_DIR" describe --tags --abbrev=0 2>/dev/null)
        if [ -n "$tag" ]; then
            echo "$tag"
        else
            # No tags yet — use short hash but mark it clearly
            echo "$(git -C "$CLONE_DIR" rev-parse --short HEAD 2>/dev/null)-dev"
        fi
    else
        echo "unknown"
    fi
}

bin_dir_on_path() {
    case ":$PATH:" in
        *":$BIN_DIR:"*) return 0 ;;
    esac
    return 1
}

print_path_hint() {
    bin_dir_on_path && return 0
    if [ -n "$PATH_RC" ]; then
        echo "Open a new terminal (or run: source $PATH_RC) to use ctx-guard."
        echo ""
        return 0
    fi
    echo "$BIN_DIR is not on your PATH, so ctx-guard and the commands above need their full path."
    echo "To fix it, add this line to your shell rc file (~/.zshrc or ~/.bashrc):"
    echo "  export PATH=\"\$HOME/.claude/scripts/bin:\$PATH\""
    echo ""
}

print_summary() {
    local version
    version=$(installed_version)
    echo ""
    echo -e "${CYAN}=== Installation Complete ===${NC}"
    echo -e "${GREEN}Version: ${version}${NC}"
    echo ""
    echo "Installed components:"
    echo "  ✓ context-guard    (PreToolUse Read and image capping)"
    echo "  ✓ bash-budget      (PostToolUse Bash output capping)"
    echo "  ✓ output-budget    (PostToolUse MCP result capping)"
    echo "  ✓ ctxwarn          (UserPromptSubmit context warnings)"
    echo "  ✓ ctx-status       (UserPromptSubmit /ctx-status command)"
    echo "  ✓ idle-compact     (Notification auto-compaction)"
    echo "  ✓ calibrate-thresholds (cross-session calibration)"
    echo "  ✓ health-dashboard (system health reporting)"
    echo "  ✓ context-base     (what fills the context at start and after a compact)"
    echo ""
    echo "State directory:  $STATE_DIR"
    echo "Settings file:    $SETTINGS_FILE"
    echo "Log file:         $STATE_DIR/log.jsonl"
    echo ""
    echo "Quick start:"
    echo "  /ctx-status               # show context size, version, hook health"
    echo "  health-dashboard          # check system health"
    echo "  context-base              # what fills the context before any work"
    echo "  calibrate-thresholds      # calibrate after 5+ sessions"
    echo "  ctx-guard dashboard       # open the web dashboard"
    echo ""
    print_path_hint
    echo "To uninstall:  curl -fsSL .../install.sh | bash -s -- --uninstall"
    echo "Restart Claude Code to activate hooks."
    echo ""
}

# ─── Main ─────────────────────────────────────────────────────────────

main() {
    parse_args "$@"

    if $UNINSTALL; then
        do_uninstall
        exit 0
    fi

    preflight
    interactive_setup

    if $VERIFY_ONLY; then
        clone_repo
        verify_install
        exit 0
    fi

    clone_repo
    detect_legacy_install
    remove_old_mlx
    install_hooks
    install_rust_filter
    if $WITH_SKILL || $INTERACTIVE; then
        install_skill
    fi
    create_dirs
    install_tray_app
    merge_settings
    add_bin_dir_to_path
    verify_install
    print_summary

    # Cleanup
    rm -rf "$(dirname "$CLONE_DIR")"
}

main "$@"