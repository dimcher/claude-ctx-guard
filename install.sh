#!/usr/bin/env bash
# claude-ctx-guard installer
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/master/install.sh | bash
#   ./install.sh                    # interactive (asks which features to enable)
#   ./install.sh --non-interactive  # defaults: hooks only
#   ./install.sh --verify           # run test suite against installed copy
#   ./install.sh --uninstall        # remove hooks and hook config; state is moved aside
#   ./install.sh --uninstall --purge  # same, and delete the state directory
#   ./install.sh --no-path          # do not add ~/.claude/scripts/bin to PATH in the shell rc file
#   ./install.sh --no-tray          # do not install the CtxGuard menu bar app (macOS)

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
    [ -z "${CTX_GUARD_CLONE_DIR:-}" ] || CTX_GUARD_CLONE_DIR=$(mixed_path "$CTX_GUARD_CLONE_DIR")
fi

REPO_URL="https://github.com/dimcher/claude-ctx-guard.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
BIN_DIR="$HOME/.claude/scripts/bin"
DASHBOARD_DIR="$HOME/.claude/scripts/dashboard"
DASHBOARD_FILES=(server.py index.html dist/main.js dist/main.js.map)
CORE_HOOKS=(idle-compact context-guard context-guard-filter ctxwarn bash-budget output-budget calibrate-thresholds health-dashboard context-base ctx-status)
BIN_SCRIPTS=(shrink claude-roomy ctx-guard)
SHARED_FILES=(ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py ctx_guard_compact_points.py ctx_guard_log.py claude-ctx-guard-config)
PYTHON_BIN=""
COMPILED_ONLY=false
STATE_DIR="$HOME/.claude/context-guard"
SIGNALS_DIR="$STATE_DIR/signals"
SETTINGS_FILE="$HOME/.claude/settings.json"
HOOK_MANIFEST="$STATE_DIR/installed-hooks.sha256"
DASHBOARD_MANIFEST="$STATE_DIR/installed-dashboard.sha256"
SMART_COMPACT_LINE='^[[:space:]]*(export[[:space:]]+)?SMART_COMPACT[A-Za-z0-9_]*([[:space:]]*=|[[:space:]]*$)'
CLONE_FETCHED=false
LEGACY_WIRED=false
LAUNCHD_PLIST="$HOME/Library/LaunchAgents/com.claude.mlx-signal-collector.plist"
if [ -n "${CTX_GUARD_CLONE_DIR:-}" ]; then
    CLONE_DIR="$CTX_GUARD_CLONE_DIR"
    CLONE_ROOT="${CTX_GUARD_CLONE_ROOT:-}"
else
    CLONE_ROOT=$(mktemp -d)
    is_windows && CLONE_ROOT=$(mixed_path "$CLONE_ROOT")
    CLONE_DIR="$CLONE_ROOT/claude-ctx-guard"
fi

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

    if is_windows; then
        ok "Windows (Git Bash) detected"
    elif command -v python3 >/dev/null 2>&1; then
        ok "Python 3 found: $(python3 --version)"
    fi
    resolve_python

    if ! command -v git >/dev/null 2>&1; then
        fail "git is required but not found."
    fi
    ok "git found"

    if is_windows; then
        info "Auto-compaction types into iTerm2 on macOS only; on Windows, Claude Code's own idle compaction does it"
    elif [ -d "/Applications/iTerm.app" ]; then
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
WITH_TRAY=true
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
            --no-tray)         WITH_TRAY=false ;;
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
            1) write_config idle_compact_tokens 80000 idle_compact_ceiling 150000 idle_compact_cache_ratio 0.9 idle_compact_wait 600 ;;
            3) write_config idle_compact_tokens 40000 idle_compact_ceiling 80000 idle_compact_cache_ratio 0.75 idle_compact_wait 120 ;;
            4) info "Skipping threshold config. Run 'claude-ctx-guard-config wizard' later." ;;
            *) info "Using balanced defaults." ;;
        esac
    else
        info "Existing config.json found — skipping preset selection."
    fi

    echo ""
}

config_json() {
    local separator=""
    printf '{'
    while [ $# -ge 2 ]; do
        printf '%s\n  "%s": %s' "$separator" "$1" "$2"
        separator=","
        shift 2
    done
    printf '\n}'
}

write_config() {
    mkdir -p "$STATE_DIR"
    config_json "$@" > "$STATE_DIR/config.json"
    ok "Wrote threshold config to $STATE_DIR/config.json"
}

PYTHON_CANDIDATES=(python3.14 python3.13 python3.12 python3.11 python3.10 python3)

is_windows && PYTHON_CANDIDATES+=(python)

windows_path() {
    if is_windows && command -v cygpath >/dev/null 2>&1; then
        cygpath -w "$1"
    else
        printf '%s\n' "$1"
    fi
}

real_interpreter() {
    local path
    path=$("$1" -c 'import sys; print(getattr(sys, "_base_executable", "") or sys.executable)' 2>/dev/null) || return 1
    [ -n "$path" ] || return 1
    if is_windows; then mixed_path "$path"; else printf '%s\n' "$path"; fi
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

python_install_hint() {
    is_windows && printf '. Install Python 3 from https://www.python.org/downloads/windows/ and tick "Add python.exe to PATH"'
}

compiled_only_allowed() {
    [ -z "${CTX_GUARD_PYTHON:-}" ] && ! is_windows
}

use_compiled_only() {
    COMPILED_ONLY=true
    mkdir -p "$STATE_DIR"
    printf '\n' > "$STATE_DIR/python"
    info "Python 3 not found: the hooks and the ctx-guard command will run as compiled binaries only"
}

resolve_python() {
    if [ -n "${CTX_GUARD_PYTHON:-}" ]; then
        PYTHON_BIN=$(real_interpreter "$CTX_GUARD_PYTHON") || PYTHON_BIN=""
    else
        PYTHON_BIN=$(newest_python) || PYTHON_BIN=""
    fi
    if [ -z "$PYTHON_BIN" ] && compiled_only_allowed; then
        use_compiled_only
        return 0
    fi
    [ -x "$PYTHON_BIN" ] || fail "Could not resolve a python3 interpreter path (got '$PYTHON_BIN')$(python_install_hint)"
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

recorded_python() {
    local recorded
    recorded=$(head -n 1 "$STATE_DIR/python" 2>/dev/null) || return 1
    [ -n "$recorded" ] && [ -x "$recorded" ] && echo "$recorded"
}

uninstall_python() {
    if [ -n "${CTX_GUARD_PYTHON:-}" ]; then
        real_interpreter "$CTX_GUARD_PYTHON"
    else
        recorded_python || newest_python
    fi
}

report_settings_removal() {
    case "$1" in
        0) ok "Removed hook entries from settings.json (backup saved next to it)" ;;
        127) warn "Neither ctx-guard-settings nor Python 3 with ctx_guard_settings.py was found; remove the claude-ctx-guard hook entries from $SETTINGS_FILE by hand" ;;
        *) warn "settings.json does not parse, so it was left as is; remove the claude-ctx-guard hook entries by hand" ;;
    esac
}

remove_settings_entries() {
    local module python_bin status=0
    python_bin=$(uninstall_python) || python_bin=$(command -v python3) || python_bin=""
    module=$(settings_module) || { module=""; python_bin=""; }
    settings_tool "$python_bin" "$module" --remove "$SETTINGS_FILE" "$HOOKS_DIR" || status=$?
    report_settings_removal "$status"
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
    if clone_present || clone_release "$CLONE_DIR" 2>/dev/null; then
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
    if [ -f "$SETTINGS_FILE" ]; then
        remove_settings_entries
    fi
    remove_compiled_hooks
    remove_installed_version_file
    remove_old_mlx
    remove_shared_files
    remove_tray_app
    retire_state_dir
    remove_skill
    clean_shell_profiles
    remove_path_lines
    remove_clone_root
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

remove_clone_root() {
    [ -n "$CLONE_ROOT" ] && [ -d "$CLONE_ROOT" ] || return 0
    rm -rf -- "${CLONE_ROOT:?}"
}

clone_present() {
    [ -n "${CTX_GUARD_CLONE_DIR:-}" ] && [ -f "$CLONE_DIR/install.sh" ]
}

clone_repo() {
    local err_file
    if clone_present; then
        ok "Using the release cloned at $CLONE_DIR"
        return 0
    fi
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

python3_works() {
    python3 -c '' >/dev/null 2>&1
}

use_windows_shebang() {
    is_windows && ! python3_works || return 0
    head -n 1 "$1" | grep -q '^#!/usr/bin/env python3' || return 0
    { echo '#!/usr/bin/env python'; tail -n +2 "$1"; } > "$1.tmp"
    mv "$1.tmp" "$1"
    chmod 755 "$1"
}

bin_script_source() {
    if $COMPILED_ONLY && [ "$1" = ctx-guard ]; then
        echo "$CLONE_DIR/bin/ctx-guard-no-python"
    else
        echo "$CLONE_DIR/bin/$1"
    fi
}

install_bin_scripts() {
    mkdir -p "$BIN_DIR"
    local script
    for script in "${BIN_SCRIPTS[@]}"; do
        if [ -f "$BIN_DIR/$script" ] && ! grep -q "claude-ctx-guard" "$BIN_DIR/$script"; then
            warn "$BIN_DIR/$script exists and is not ours; left as is"
            continue
        fi
        cp "$(bin_script_source "$script")" "$BIN_DIR/$script"
        chmod 755 "$BIN_DIR/$script"
        use_windows_shebang "$BIN_DIR/$script"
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

rust_python() {
    if $COMPILED_ONLY; then echo ""; else echo "${PYTHON_BIN:-python3}"; fi
}

load_rust_helpers() {
    [ -f "$CLONE_DIR/scripts/rust-binaries.sh" ] || return 1
    RUST_PYTHON=$(rust_python)
    export RUST_PYTHON
    source "$CLONE_DIR/scripts/rust-binaries.sh"
}

missing_compiled_hooks() {
    local binary missing=()
    for binary in "${RUST_BINARIES[@]}"; do
        rust_is_ours "$binary" || missing+=("$binary")
    done
    echo "${missing[*]:-}"
}

no_python_hint() {
    echo "Python 3 was not found, so the hooks can only run compiled. $1. Install Python 3 (brew install python3, or your package manager) or Rust (https://rustup.rs), then run the installer again"
}

require_compiled_hooks() {
    local missing
    $COMPILED_ONLY || return 0
    missing=$(missing_compiled_hooks)
    [ -z "$missing" ] || fail "$(no_python_hint "These compiled hooks could not be installed: $missing")"
    ok "All compiled hooks are in place, so the hooks run without Python"
}

install_rust_filter() {
    if is_windows; then
        info "Compiled hooks are not built for Windows; the Python hooks run"
        return 0
    fi
    if ! load_rust_helpers; then
        $COMPILED_ONLY && fail "$(no_python_hint "This checkout has no compiled hook sources")"
        info "No compiled hook sources in this checkout — skipping"
        return 0
    fi
    info "Installing compiled hooks (${RUST_BINARIES[*]}): prebuilt from the release, else built with cargo..."
    rust_cargo_available || info "cargo not found — without a prebuilt release the Python hooks run. Install with: brew install rust"
    rust_refresh_binaries
    require_compiled_hooks
}

load_version_helpers() {
    [ -f "$CLONE_DIR/scripts/version-file.sh" ] || return 1
    source "$CLONE_DIR/scripts/version-file.sh"
}

install_version_file() {
    load_version_helpers && write_version_file "$CLONE_DIR"
    return 0
}

remove_installed_version_file() {
    if $CLONE_FETCHED && load_version_helpers; then
        remove_version_file
    elif [ -e "$HOME/.claude/scripts/VERSION" ]; then
        warn "Could not fetch the repo, so $HOME/.claude/scripts/VERSION was left in place"
    fi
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
TRAY_LABEL="com.ctxguard.tray"
TRAY_PLIST_NAME="$TRAY_LABEL.plist"
TRAY_PLIST_DEST="$HOME/Library/LaunchAgents/$TRAY_PLIST_NAME"
TRAY_BUNDLE_ID="com.dimcher.ctx-guard"
TRAY_BINARY="Contents/MacOS/ctx-guard-desktop"
TRAY_ASSET="ctx-guard-tray-macos.zip"
TRAY_REPO="dimcher/claude-ctx-guard"
TRAY_MANIFEST="$STATE_DIR/installed-tray.sha256"
TRAY_LOG="$HOME/Library/Logs/ctx-guard-tray.log"
TRAY_SYSTEM_APPS="/Applications"
TRAY_USER_APPS="$HOME/Applications"
TRAY_SOURCE_APP=""

tray_supported() {
    [ "$(uname)" = "Darwin" ]
}

tray_wanted() {
    $WITH_TRAY && [ "${CTX_GUARD_NO_TRAY:-}" != 1 ]
}

tray_app_sha() {
    file_sha "$1/$TRAY_BINARY"
}

tray_recorded_sha() {
    [ -f "$TRAY_MANIFEST" ] && head -n 1 "$TRAY_MANIFEST" | cut -d' ' -f1
}

tray_recorded_path() {
    [ -f "$TRAY_MANIFEST" ] && head -n 1 "$TRAY_MANIFEST" | sed 's/^[^ ]*  //'
}

tray_is_ours() {
    local app="$1" sha
    [ -f "$app/$TRAY_BINARY" ] && [ ! -L "$app" ] || return 1
    sha=$(tray_recorded_sha) || return 1
    [ "$(tray_recorded_path)" = "$app" ] && [ -n "$sha" ] && [ "$sha" = "$(tray_app_sha "$app")" ]
}

tray_record() {
    local staged
    mkdir -p "$STATE_DIR"
    staged=$(mktemp "$TRAY_MANIFEST.XXXXXX") || return 1
    printf '%s  %s\n' "$(tray_app_sha "$1")" "$1" > "$staged"
    mv -f "$staged" "$TRAY_MANIFEST"
}

tray_pick_install_dir() {
    local recorded
    recorded=$(tray_recorded_path || true)
    if [ -n "$recorded" ] && [ -w "$(dirname "$recorded")" ]; then
        dirname "$recorded"
    elif [ -w "$TRAY_SYSTEM_APPS" ]; then
        echo "$TRAY_SYSTEM_APPS"
    else
        echo "$TRAY_USER_APPS"
    fi
}

tray_release_tag() {
    git -C "$CLONE_DIR" describe --tags --exact-match HEAD 2>/dev/null | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$'
}

tray_gh_signed_in() {
    command -v gh >/dev/null 2>&1 && gh auth status --hostname github.com >/dev/null 2>&1
}

tray_attestation_verified() {
    gh attestation verify "$1" --repo "$TRAY_REPO" --signer-workflow "$TRAY_REPO/.github/workflows/auto-release.yml" \
        --source-ref refs/heads/master --deny-self-hosted-runners >/dev/null 2>&1 \
        || { warn "The tray app download failed the build provenance check"; return 1; }
}

tray_provenance_ok() {
    tray_gh_signed_in && { tray_attestation_verified "$1"; return; }
    if [ "${CTX_GUARD_ALLOW_UNVERIFIED:-}" = 1 ]; then
        info "gh is not signed in to github.com; installing the unverified tray app because CTX_GUARD_ALLOW_UNVERIFIED=1"
        return 0
    fi
    warn "Tray app download skipped: its build provenance cannot be checked because gh is not signed in to github.com. Run gh auth login, or set CTX_GUARD_ALLOW_UNVERIFIED=1 to accept it unverified"
    return 1
}

tray_bundle_id() {
    /usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$1/Contents/Info.plist" 2>/dev/null
}

tray_app_is_valid() {
    local app="$1"
    [ -d "$app" ] && [ ! -L "$app" ] && [ -x "$app/$TRAY_BINARY" ] \
        && [ "$(tray_bundle_id "$app")" = "$TRAY_BUNDLE_ID" ] \
        && codesign --verify --deep --strict "$app" >/dev/null 2>&1
}

tray_unpack() {
    local zip="$1" dest="$2"
    mkdir -p "$dest"
    ditto -x -k "$zip" "$dest" 2>/dev/null || { warn "The tray app archive could not be unpacked"; return 1; }
    if [ "$(ls -A "$dest")" != "$TRAY_APP_NAME" ] || ! tray_app_is_valid "$dest/$TRAY_APP_NAME"; then
        warn "The tray app archive was rejected"
        return 1
    fi
}

tray_download() {
    local tag="$1" work="$2"
    curl -fsSL --proto =https --max-time 300 -o "$work/$TRAY_ASSET" \
        "https://github.com/$TRAY_REPO/releases/download/$tag/$TRAY_ASSET" 2>/dev/null \
        || { info "Release $tag has no prebuilt tray app"; return 1; }
    tray_provenance_ok "$work/$TRAY_ASSET" || return 1
    tray_unpack "$work/$TRAY_ASSET" "$work/unpacked" || return 1
    TRAY_SOURCE_APP="$work/unpacked/$TRAY_APP_NAME"
}

tray_cargo_tauri_available() {
    command -v cargo >/dev/null 2>&1 && cargo tauri --version >/dev/null 2>&1
}

tray_build_allowed() {
    case "${CTX_GUARD_BUILD:-auto}" in auto|source) return 0 ;; *) return 1 ;; esac
}

tray_cargo_build() {
    (cd "$1" && CARGO_TARGET_DIR="$1/target" cargo tauri build --bundles app --ci) >"$2" 2>&1
}

tray_build_locally() {
    local src="$CLONE_DIR/desktop/src-tauri" log="$1/tray-build.log" app
    app="$src/target/release/bundle/macos/$TRAY_APP_NAME"
    tray_build_allowed && tray_cargo_tauri_available || return 1
    with_spinner "Building the tray app with cargo tauri (takes a few minutes)..." tray_cargo_build "$src" "$log" \
        || { warn "The tray app build failed; see $log"; tail -n 20 "$log" >&2; return 1; }
    codesign --force --deep --sign - "$app" >/dev/null 2>&1 || true
    tray_app_is_valid "$app" || { warn "The tray app build did not produce a valid $TRAY_APP_NAME"; return 1; }
    TRAY_SOURCE_APP="$app"
}

tray_obtain() {
    local work="$1" tag
    tag=$(tray_release_tag || true)
    if [ -n "$tag" ] && tray_download "$tag" "$work"; then
        return 0
    fi
    tray_build_locally "$work"
}

tray_domain() {
    echo "gui/$(id -u)"
}

tray_unload() {
    launchctl bootout "$(tray_domain)/$TRAY_LABEL" >/dev/null 2>&1 || true
}

tray_stop_app() {
    pkill -f "^$1/$TRAY_BINARY" 2>/dev/null || true
}

tray_delete_app() {
    case "$1" in
        */"$TRAY_APP_NAME") rm -rf -- "${1:?}" ;;
        *) return 1 ;;
    esac
}

tray_move_aside() {
    local stale="$STATE_DIR/.stale"
    mkdir -p "$stale" || return 1
    mv "$1" "$stale/$TRAY_APP_NAME.$(date +%Y%m%d%H%M%S)" || return 1
    warn "$1 was not installed by this installer; moved it to $stale"
}

tray_clear_dest() {
    local dest="$1"
    [ -e "$dest" ] || [ -L "$dest" ] || return 0
    tray_stop_app "$dest"
    if tray_is_ours "$dest"; then
        tray_delete_app "$dest"
    else
        tray_move_aside "$dest"
    fi
}

tray_clear_quarantine() {
    if xattr -p com.apple.quarantine "$1" >/dev/null 2>&1; then
        xattr -dr com.apple.quarantine "$1" 2>/dev/null || true
    fi
}

tray_stage_copy() {
    local src="$1" staged="$2"
    rm -rf -- "${staged:?}"
    ditto "$src" "$staged" || { rm -rf -- "${staged:?}"; return 1; }
}

tray_place() {
    local src="$1" dest="$2/$TRAY_APP_NAME" staged="$2/.$TRAY_APP_NAME.new"
    mkdir -p "$2" || return 1
    tray_stage_copy "$src" "$staged" || return 1
    tray_clear_dest "$dest" || { rm -rf -- "${staged:?}"; return 1; }
    mv "$staged" "$dest" || return 1
    tray_clear_quarantine "$dest"
    tray_record "$dest"
}

tray_plist_is_ours() {
    [ ! -e "$TRAY_PLIST_DEST" ] || grep -q "<string>$TRAY_LABEL</string>" "$TRAY_PLIST_DEST"
}

sed_replacement_escape() {
    printf '%s' "$1" | sed -e 's/[\\&#]/\\&/g'
}

xml_escape() {
    printf '%s' "$1" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g'
}

tray_render_plist() {
    local app="$1" src="$CLONE_DIR/desktop/$TRAY_PLIST_NAME" staged
    [ -f "$src" ] && tray_plist_is_ours || return 1
    mkdir -p "$(dirname "$TRAY_PLIST_DEST")" "$(dirname "$TRAY_LOG")"
    staged=$(mktemp "$TRAY_PLIST_DEST.XXXXXX") || return 1
    local app_text log_text
    app_text=$(sed_replacement_escape "$(xml_escape "$app")")
    log_text=$(sed_replacement_escape "$(xml_escape "$TRAY_LOG")")
    sed -e "s#/Applications/$TRAY_APP_NAME#$app_text#" -e "s#/tmp/ctxguard-tray.log#$log_text#g" "$src" > "$staged"
    mv -f "$staged" "$TRAY_PLIST_DEST"
}

tray_loaded() {
    launchctl print "$(tray_domain)/$TRAY_LABEL" >/dev/null 2>&1
}

tray_wait_unloaded() {
    local tries=0
    while tray_loaded && [ "$tries" -lt 10 ]; do
        sleep 1
        tries=$((tries + 1))
    done
}

tray_bootstrap() {
    launchctl bootstrap "$(tray_domain)" "$TRAY_PLIST_DEST" >/dev/null 2>&1 || tray_loaded
}

tray_start() {
    local app="$1"
    tray_unload
    tray_wait_unloaded
    tray_stop_app "$app"
    if tray_bootstrap; then
        ok "Tray app started; it starts again at login (log: $TRAY_LOG)"
    else
        warn "Could not register the tray app with launchd. Run: launchctl bootstrap $(tray_domain) $TRAY_PLIST_DEST"
    fi
}

tray_install_from() {
    local dir
    dir=$(tray_pick_install_dir)
    tray_unload
    tray_place "$1" "$dir" || { warn "Could not install $TRAY_APP_NAME into $dir"; return 0; }
    ok "Installed $TRAY_APP_NAME to $dir"
    if tray_render_plist "$dir/$TRAY_APP_NAME"; then
        tray_start "$dir/$TRAY_APP_NAME"
    else
        warn "$TRAY_PLIST_DEST was not written by this installer; left as is, so the tray app does not start at login"
    fi
}

tray_explain_skip() {
    warn "Tray app not installed: this release has no prebuilt app and cargo tauri is not available"
    warn "To build it here: cargo install tauri-cli --locked, then run the installer again"
}

install_tray_app() {
    tray_supported || { info "Tray app skipped (macOS only)"; return 0; }
    tray_wanted || { info "Tray app skipped (--no-tray)"; return 0; }
    local work
    work=$(mktemp -d)
    if tray_obtain "$work"; then
        tray_install_from "$TRAY_SOURCE_APP"
    else
        tray_explain_skip
    fi
    rm -rf -- "${work:?}"
}

tray_remove_plist() {
    [ -f "$TRAY_PLIST_DEST" ] || return 0
    if tray_plist_is_ours; then
        rm -f "$TRAY_PLIST_DEST"
        ok "Removed the tray app LaunchAgent"
    fi
}

tray_remove_recorded_app() {
    local app
    app=$(tray_recorded_path || true)
    [ -n "$app" ] && [ -e "$app" ] || return 0
    if tray_is_ours "$app"; then
        tray_stop_app "$app"
        tray_delete_app "$app" && ok "Removed $app"
    else
        warn "$app changed since it was installed; left as is"
    fi
}

tray_warn_unrecorded_app() {
    local app="$TRAY_SYSTEM_APPS/$TRAY_APP_NAME"
    [ -e "$app" ] && [ "$(tray_recorded_path || true)" != "$app" ] || return 0
    warn "$app was not installed by this installer; left as is. Delete it by hand if you no longer want it"
}

remove_tray_app() {
    tray_supported || return 0
    info "Removing the CtxGuard tray app..."
    tray_unload
    tray_remove_plist
    tray_warn_unrecorded_app
    tray_remove_recorded_app
    rm -f "$TRAY_MANIFEST"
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
    local status=0
    settings_tool "$PYTHON_BIN" "$HOOKS_DIR/ctx_guard_settings.py" "$SETTINGS_FILE" "$HOOKS_DIR" "$PYTHON_BIN" || status=$?
    case "$status" in
        0) ok "settings.json updated (a changed file is backed up first)" ;;
        127) fail "settings.json was not changed: neither ctx-guard-settings nor Python 3 could run. Install Python 3, then run the installer again" ;;
        *) fail "settings.json was not changed: it does not parse as JSON. Fix it, then run the installer again" ;;
    esac
}

# ─── Self-verification ───────────────────────────────────────────────

dry_run_hooks() {
    local scratch
    scratch=$(mktemp -d)
    echo '{"notification_type":"idle_prompt","transcript_path":"/dev/null","session_id":"test"}' | \
        HOME="$scratch" USERPROFILE="$(windows_path "$scratch")" "$PYTHON_BIN" "$HOOKS_DIR/idle-compact" 2>/dev/null || true
    echo '{"transcript_path":"/dev/null"}' | \
        HOME="$scratch" USERPROFILE="$(windows_path "$scratch")" "$PYTHON_BIN" "$HOOKS_DIR/ctxwarn" 2>/dev/null || true
    rm -r "$scratch"
}

settings_names_events() {
    local event
    for event in PreToolUse PostToolUse UserPromptSubmit Notification; do
        grep -q "\"$event\"" "$SETTINGS_FILE" || return 1
    done
}

settings_has_our_events() {
    if $COMPILED_ONLY; then
        settings_names_events
        return
    fi
    "$PYTHON_BIN" -c "
import json
with open('$SETTINGS_FILE') as f: s = json.load(f)
hooks = s.get('hooks', {})
assert 'PreToolUse' in hooks, 'Missing PreToolUse'
assert 'PostToolUse' in hooks, 'Missing PostToolUse'
assert 'UserPromptSubmit' in hooks, 'Missing UserPromptSubmit'
assert 'Notification' in hooks, 'Missing Notification'
" 2>/dev/null
}

smoke_test_compiled_hooks() {
    local binary
    if ! load_rust_helpers; then
        info "No compiled hook helpers in this checkout; skipping the compiled start-up checks"
        return 0
    fi
    for binary in "${RUST_BINARIES[@]}"; do
        rust_smoke_test "$binary" "$BIN_DIR/$binary" || fail "Compiled $binary failed its start-up check"
    done
    ok "Compiled hooks passed their start-up checks"
}

check_hook_syntax() {
    local hook
    if $COMPILED_ONLY; then
        info "Python 3 not found: skipping the Python syntax check of the hook scripts"
        return 0
    fi
    for hook in "${CORE_HOOKS[@]}"; do
        if [ -f "$HOOKS_DIR/$hook" ] && ! "$PYTHON_BIN" -m py_compile "$HOOKS_DIR/$hook" 2>/dev/null; then
            fail "Syntax error in $hook"
        fi
    done
}

run_hook_checks() {
    if $COMPILED_ONLY; then
        smoke_test_compiled_hooks
    else
        dry_run_hooks
    fi
}

run_test_suite() {
    if is_windows; then
        info "Test suite skipped on Windows: it targets macOS and Linux"
    elif $COMPILED_ONLY; then
        info "Test suite skipped: it needs Python 3"
    elif [ -d "$CLONE_DIR/tests" ]; then
        info "Running test suite..."
        if env -u CTX_GUARD_REF "$PYTHON_BIN" -m unittest discover -s "$CLONE_DIR/tests" -v 2>&1; then
            ok "All tests passed"
        else
            warn "Some tests failed"
        fi
    fi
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

    check_hook_syntax

    # Check settings.json has our hooks
    if [ -f "$SETTINGS_FILE" ]; then
        if ! settings_has_our_events; then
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

    run_hook_checks
    run_test_suite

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

print_no_python_note() {
    $COMPILED_ONLY || return 0
    echo "Python 3 was not found: the hooks, context-base, claude-ctx-guard-config, the web dashboard and"
    echo "the ctx-guard command run as compiled binaries. A ctx-guard subcommand whose tool has no compiled"
    echo "build says it needs Python 3; install it and run the installer again to get the full set."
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
    print_no_python_note
    echo "To uninstall:  curl -fsSL .../install.sh | bash -s -- --uninstall"
    echo "Restart Claude Code to activate hooks."
    echo ""
}

# ─── Run the installer of the cloned release ─────────────────────────

reexec_wanted() {
    [ "${CTX_GUARD_REEXEC:-}" != 1 ]
}

script_is_piped() {
    [ ! -t 0 ] && [ ! -f "$0" ]
}

tty_readable() {
    { : </dev/tty; } 2>/dev/null
}

# The script piped from main can be newer or older than the release it clones, so the
# cloned release's own install.sh does the work. Under curl | bash stdin is the pipe,
# so prompts read from the terminal instead.
run_cloned_installer() {
    if script_is_piped && tty_readable; then
        exec env CTX_GUARD_REEXEC=1 CTX_GUARD_CLONE_DIR="$CLONE_DIR" CTX_GUARD_CLONE_ROOT="$CLONE_ROOT" \
            bash "$CLONE_DIR/install.sh" "$@" </dev/tty
    fi
    exec env CTX_GUARD_REEXEC=1 CTX_GUARD_CLONE_DIR="$CLONE_DIR" CTX_GUARD_CLONE_ROOT="$CLONE_ROOT" \
        bash "$CLONE_DIR/install.sh" "$@"
}

hand_over_to_release() {
    reexec_wanted || return 0
    if $UNINSTALL; then
        fetch_uninstall_clone
        $CLONE_FETCHED || return 0
    else
        clone_repo
    fi
    [ -f "$CLONE_DIR/install.sh" ] || return 0
    run_cloned_installer "$@"
}

# ─── Main ─────────────────────────────────────────────────────────────

main() {
    parse_args "$@"
    hand_over_to_release "$@"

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
    install_version_file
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
    remove_clone_root
}

main "$@"