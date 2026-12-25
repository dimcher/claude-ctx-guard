#!/usr/bin/env bash
# context-guard installer
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/dimcher/context-guard/master/install.sh | bash
#   ./install.sh                    # interactive (asks which features to enable)
#   ./install.sh --non-interactive  # defaults: hooks only
#   ./install.sh --verify           # check the installed copy and run the test suite
#   ./install.sh --with-skill       # also install the /ctxGuard skill
#   ./install.sh --uninstall        # remove hooks and hook config; state is moved aside
#   ./install.sh --uninstall --purge  # same, and delete the state directory
#   ./install.sh --no-path          # do not add ~/.claude/scripts/bin to PATH in the shell rc file
#   ./install.sh --no-tray          # do not install the CtxGuard tray app (macOS menu bar, Windows notification area)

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

REPO_URL="https://github.com/dimcher/context-guard.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
BIN_DIR="$HOME/.claude/scripts/bin"
DASHBOARD_DIR="$HOME/.claude/scripts/dashboard"
DASHBOARD_FILES=(server.py index.html dist/main.js dist/main.js.map vendor/chart.umd.js)
CORE_HOOKS=()
SHARED_MODULES=()
HOOK_TOOLS=()
BIN_SCRIPTS=(shrink claude-roomy ctx-guard)
PYTHON_BIN=""
COMPILED_ONLY=false
STATE_DIR="$HOME/.claude/context-guard"
SIGNALS_DIR="$STATE_DIR/signals"
SETTINGS_FILE="$HOME/.claude/settings.json"
HOOK_MANIFEST="$STATE_DIR/installed-hooks.sha256"
DASHBOARD_MANIFEST="$STATE_DIR/installed-dashboard.sha256"
SKILL_DIR="$HOME/.claude/skills/ctxGuard"
SKILL_MANIFEST="$STATE_DIR/installed-skill.sha256"
CREATED_DIRS_FILE="$STATE_DIR/created-dirs"
WINDOWS_PATH_RECORD="$STATE_DIR/windows-user-path"
CMD_SHIM="$BIN_DIR/ctx-guard.cmd"
SMART_COMPACT_LINE='^[[:space:]]*export[[:space:]]+SMART_COMPACT=observe[[:space:]]*$'
VERIFY_ERRORS=0
CLONE_FETCHED=false
LEGACY_WIRED=false
LAUNCHD_PLIST="$HOME/Library/LaunchAgents/com.claude.mlx-signal-collector.plist"
if [ -n "${CTX_GUARD_CLONE_DIR:-}" ]; then
    CLONE_DIR="$CTX_GUARD_CLONE_DIR"
    CLONE_ROOT="${CTX_GUARD_CLONE_ROOT:-}"
else
    CLONE_ROOT=$(mktemp -d)
    is_windows && CLONE_ROOT=$(mixed_path "$CLONE_ROOT")
    CLONE_DIR="$CLONE_ROOT/context-guard"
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
    elif command -v python3 >/dev/null 2>&1 && ! is_macos_python_stub python3; then
        ok "Python 3 found: $(python3 --version)"
    fi
    resolve_python

    if ! command -v git >/dev/null 2>&1; then
        fail "git is required but not found."
    fi
    ok "git found"

    if command -v claude >/dev/null 2>&1; then
        ok "Claude Code found: $(claude --version 2>/dev/null | head -1)"
    else
        warn "Claude Code (the 'claude' command) not found on PATH — install it first; the hooks activate once you open it"
    fi

    if is_windows; then
        info "Auto-compaction types /compact into the terminal on macOS/Linux; on Windows, Claude Code's own idle compaction does it"
    else
        ok "Auto-compact typing enabled (types /compact into the terminal)"
    fi
}

# ─── Interactive feature selection ───────────────────────────────────

INTERACTIVE=false
VERIFY_ONLY=false
UNINSTALL=false
PURGE=false
WITH_SKILL=false
NO_SKILL=false
ADD_PATH=true
WITH_TRAY=true
[ "${CTX_GUARD_NO_PATH:-}" = 1 ] && ADD_PATH=false
PATH_RC=""
WINDOWS_PATH_ON=false
PATH_LINE='if [ -d "$HOME/.claude/scripts/bin" ]; then export PATH="$HOME/.claude/scripts/bin:$PATH"; fi'

print_usage() {
    cat <<'EOF'
Usage: install.sh [options]

Installs the context-guard hooks for Claude Code.

Options:
  --interactive     Choose threshold presets and features step by step
  --non-interactive Use defaults (the curl | bash default)
  --with-skill       Install the /ctxGuard skill (now the default)
  --no-skill         Skip the /ctxGuard skill
  --verify           Only verify an existing install
  --uninstall        Remove the hooks (state kept in a .removed-<timestamp> folder)
  --purge            With --uninstall, delete the state folder too
  --no-path          Do not add ~/.claude/scripts/bin to PATH
  --no-tray           Do not install the tray app
  --help, -h         Show this help
  --version, -V      Print the version this installer would install
EOF
}

parse_args() {
    for arg in "$@"; do
        case "$arg" in
            --interactive)     INTERACTIVE=true ;;
            --non-interactive) INTERACTIVE=false ;;
            --with-mlx|--smart-observe) warn "$arg was removed (smart score and MLX are gone), ignoring it" ;;
            --with-skill)      WITH_SKILL=true ;;
            --no-skill)        NO_SKILL=true ;;
            --help|-h)         print_usage; exit 0 ;;
            --version|-V)      echo "context-guard $(installed_version 2>/dev/null || echo unknown)"; exit 0 ;;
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
        echo " 4) Skip — use defaults, configure later with context-guard-config"
        read -rp "Choose [1-4, default 2]: " preset_choice
        case "${preset_choice:-2}" in
            1) write_config idle_compact_tokens 80000 idle_compact_ceiling 150000 idle_compact_cache_ratio 0.9 idle_compact_wait 600 ;;
            3) write_config idle_compact_tokens 40000 idle_compact_ceiling 80000 idle_compact_cache_ratio 0.75 idle_compact_wait 120 ;;
            4) info "Skipping threshold config. Run 'context-guard-config wizard' later." ;;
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
        ! is_macos_python_stub "$candidate" || continue
        python_new_enough "$candidate" || continue
        path=$(real_interpreter "$candidate") || continue
        [ -x "$path" ] && { echo "$path"; return 0; }
    done
    windows_py_launcher
}

python_install_hint() {
    is_windows && printf '. Install Python 3 from https://www.python.org/downloads/windows/ and tick "Add python.exe to PATH"'
}

compiled_only_allowed() {
    [ -z "${CTX_GUARD_PYTHON:-}" ]
}

use_compiled_only() {
    COMPILED_ONLY=true
    mkdir -p "$STATE_DIR"
    printf '\n' > "$STATE_DIR/python"
    info "Python 3 not found: the hooks and the ctx-guard command will run as compiled binaries only"
}

resolve_python() {
    if [ -n "${CTX_GUARD_PYTHON:-}" ]; then
        python_new_enough "$CTX_GUARD_PYTHON" \
            || fail "CTX_GUARD_PYTHON ($CTX_GUARD_PYTHON) is not a usable Python 3.10 or newer$(python_install_hint)"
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
        */context-guard/*libexec/hooks/"$1") return 0 ;;
    esac
    return 1
}

hook_is_ours() {
    [ -f "$HOOKS_DIR/$1" ] && { matches_manifest "$1" || matches_clone "$1" || links_into_brew_hooks "$1"; }
}

manifest_present() {
    [ -s "$HOOK_MANIFEST" ]
}

legacy_install_wired() {
    ! manifest_present && [ -f "$SETTINGS_FILE" ] && grep -qF "$HOOKS_DIR/context-guard" "$SETTINGS_FILE"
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

hook_left_alone() {
    { [ -e "$HOOKS_DIR/$1" ] || [ -L "$HOOKS_DIR/$1" ]; } && ! hook_is_replaceable "$1"
}

kept_hook_names() {
    local name kept=""
    for name in $(owned_scripts); do
        hook_left_alone "$name" && kept="$kept $name"
    done
    printf '%s' "${kept# }"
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

hook_list_file() {
    local candidate
    for candidate in "$CLONE_DIR/scripts/hooks.list" "$(dirname "$0")/scripts/hooks.list"; do
        if [ -f "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

add_listed_name() {
    case "$1" in
        module) SHARED_MODULES+=("$2") ;;
        hook) CORE_HOOKS+=("$2") ;;
        tool) HOOK_TOOLS+=("$2") ;;
    esac
}

load_hook_lists() {
    local list kind name
    list=$(hook_list_file) || return 1
    CORE_HOOKS=()
    SHARED_MODULES=()
    HOOK_TOOLS=()
    while read -r kind name _; do
        add_listed_name "$kind" "$name"
    done < "$list"
}

require_hook_lists() {
    load_hook_lists || fail "scripts/hooks.list was not found in $CLONE_DIR"
}

listed_names() {
    printf '%s\n' ${SHARED_MODULES[@]+"${SHARED_MODULES[@]}"} ${CORE_HOOKS[@]+"${CORE_HOOKS[@]}"} ${HOOK_TOOLS[@]+"${HOOK_TOOLS[@]}"}
}

manifest_names() {
    [ -f "$HOOK_MANIFEST" ] || return 0
    awk 'NF >= 2 {print $2}' "$HOOK_MANIFEST"
}

owned_names() {
    { listed_names; manifest_names; } | awk 'NF && !seen[$0]++'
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
    [ -n "$recorded" ] && [ -x "$recorded" ] && ! is_macos_python_stub "$recorded" && echo "$recorded"
}

real_python3() {
    ! is_macos_python_stub python3 || return 1
    command -v python3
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
        127) warn "Neither ctx-guard-settings nor Python 3 with ctx_guard_settings.py was found; remove the context-guard hook entries from $SETTINGS_FILE by hand" ;;
        *) warn "settings.json does not parse, so it was left as is; remove the context-guard hook entries by hand" ;;
    esac
}

remove_settings_entries() {
    local module python_bin status=0
    python_bin=$(uninstall_python) || python_bin=$(real_python3) || python_bin=""
    module=$(settings_module) || { module=""; python_bin=""; }
    CTX_GUARD_KEEP_HOOKS=$(kept_hook_names) settings_tool "$python_bin" "$module" --remove "$SETTINGS_FILE" "$HOOKS_DIR" || status=$?
    report_settings_removal "$status"
}

owned_modules() {
    owned_names | grep '\.py$' || true
}

owned_scripts() {
    owned_names | grep -v '\.py$' || true
}

remove_hook_caches() {
    local hook
    rm -f "$HOOKS_DIR"/__pycache__/ctx_guard_*.pyc
    for hook in $(owned_scripts) mlx-signal-collector; do
        rm -f "$HOOKS_DIR/__pycache__/${hook}"cpython-*.pyc
    done
    rmdir "$HOOKS_DIR/__pycache__" 2>/dev/null || true
}

remove_shared_files() {
    local file
    for file in $(owned_modules); do
        remove_owned_file "$file"
    done
    remove_hook_caches
    rm -rf "$HOOKS_DIR/.ctxwarn-state"
}

remove_hook_scripts() {
    local hook
    [ -n "$(owned_names)" ] || warn "No hook list or install record found, so hook scripts in $HOOKS_DIR were left in place"
    for hook in $(owned_scripts); do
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
    rmdir "$DASHBOARD_DIR/dist" "$DASHBOARD_DIR/vendor" "$DASHBOARD_DIR" 2>/dev/null || true
}

remove_bin_scripts() {
    local script
    for script in "${BIN_SCRIPTS[@]}"; do
        if [ -f "$BIN_DIR/$script" ] && grep -qE 'context-guard|claude-ctx-guard' "$BIN_DIR/$script"; then
            rm "$BIN_DIR/$script"
            ok "Removed $script"
        fi
    done
    remove_windows_shim
}

remove_windows_shim() {
    [ -f "$CMD_SHIM" ] && grep -qE 'context-guard|claude-ctx-guard' "$CMD_SHIM" || return 0
    rm "$CMD_SHIM"
    ok "Removed ctx-guard.cmd"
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
    note_recall_index "$backup"
}

note_recall_index() {
    [ -f "$1/recall.db" ] || return 0
    info "Recall's index (recall.db) is kept in $1; delete that folder to remove it"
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
        fish) echo "$HOME/.config/fish/config.fish" ;;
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

# The PATH line for the shell that owns $1; fish uses its own syntax.
path_line_for() {
    case "$(basename "${SHELL:-}")" in
        fish) printf '%s\n' 'if test -d "$HOME/.claude/scripts/bin"; set -gx PATH $HOME/.claude/scripts/bin $PATH; end' ;;
        *) printf '%s\n' "$PATH_LINE" ;;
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
    path_line_for "$rc" >> "$rc"
}

rc_has_path_line() {
    [ -f "$1" ] && grep -qxF "$(path_line_for "$1")" "$1"
}

add_bin_dir_to_path() {
    local rc
    $ADD_PATH || return 0
    bin_dir_on_path && return 0
    rc=$(shell_rc_file) || return 0
    if [ "$(basename "${SHELL:-}")" = fish ]; then
        mkdir -p "$(dirname "$rc")" || return 0
    fi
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
    grep -vxF "$(path_line_for "$rc")" "$rc" > "$kept"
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

shell_rc_candidates() {
    printf '%s\n' "${ZDOTDIR:-$HOME}/.zshrc" "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile" "$HOME/.bash_login" "$HOME/.profile" \
        | awk '!seen[$0]++'
}

remove_path_lines() {
    local rc
    while IFS= read -r rc; do
        remove_path_line "$rc"
    done < <(shell_rc_candidates)
}

windows_user_path() {
    local script="$CLONE_DIR/scripts/windows-user-path.ps1"
    [ -f "$script" ] && command -v powershell.exe >/dev/null 2>&1 || return 1
    powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$(windows_path "$script")" \
        -Action "$1" -Dir "$(windows_path "$BIN_DIR")" 2>/dev/null | tr -d '\r'
}

add_bin_dir_to_windows_path() {
    is_windows && $ADD_PATH || return 0
    local result
    result=$(windows_user_path Add) || result=""
    case "$result" in
        added)
            mkdir -p "$STATE_DIR"
            windows_path "$BIN_DIR" > "$WINDOWS_PATH_RECORD"
            WINDOWS_PATH_ON=true
            ok "Added $(windows_path "$BIN_DIR") to your Windows user PATH"
            ;;
        present) WINDOWS_PATH_ON=true ;;
        *) warn "Could not add $(windows_path "$BIN_DIR") to your Windows user PATH; in CMD and PowerShell run ctx-guard by its full path" ;;
    esac
}

remove_bin_dir_from_windows_path() {
    is_windows && [ -f "$WINDOWS_PATH_RECORD" ] || return 0
    local result
    result=$(windows_user_path Remove) || result=""
    case "$result" in
        removed) ok "Removed $(windows_path "$BIN_DIR") from your Windows user PATH" ;;
        absent) ;;
        *)
            warn "Could not remove $(windows_path "$BIN_DIR") from your Windows user PATH; remove it in Environment Variables (search the Start menu for \"environment\")"
            return 0
            ;;
    esac
    rm -f "$WINDOWS_PATH_RECORD"
}

clean_shell_profiles() {
    local rc
    while IFS= read -r rc; do
        clean_rc_file "$rc"
    done < <(shell_rc_candidates)
}

skill_recorded_sha() {
    [ -f "$SKILL_MANIFEST" ] || return 0
    awk '$2 == "SKILL.md" {print $1}' "$SKILL_MANIFEST"
}

skill_links_into_brew() {
    local target
    target=$(readlink "$SKILL_DIR/SKILL.md" 2>/dev/null) || return 1
    case "$target" in
        */context-guard/*libexec/skills/ctxGuard/SKILL.md) return 0 ;;
    esac
    return 1
}

skill_matches_record() {
    local recorded
    recorded=$(skill_recorded_sha)
    [ -n "$recorded" ] && [ -f "$SKILL_DIR/SKILL.md" ] && [ "$(file_sha "$SKILL_DIR/SKILL.md")" = "$recorded" ]
}

shipped_skill_list() {
    local candidate
    for candidate in "$CLONE_DIR/scripts/shipped-skills.sha256" "$(dirname "$0")/scripts/shipped-skills.sha256"; do
        if [ -f "$candidate" ]; then
            echo "$candidate"
            return 0
        fi
    done
    return 1
}

skill_sha_was_shipped() {
    local list
    list=$(shipped_skill_list) || return 1
    awk -v sha="$1" '$1 == sha { found = 1 } END { exit !found }' "$list"
}

skill_blob_in_clone_history() {
    local blob
    [ -e "$CLONE_DIR/.git" ] || return 1
    blob=$(git hash-object "$1" 2>/dev/null) || return 1
    git -C "$CLONE_DIR" log --all --raw --no-abbrev --format= -- skills/ctxGuard/SKILL.md 2>/dev/null \
        | awk -v blob="$blob" '$4 == blob { found = 1 } END { exit !found }'
}

skill_matches_shipped_version() {
    local target="$SKILL_DIR/SKILL.md"
    [ -f "$target" ] && [ ! -L "$target" ] || return 1
    cmp -s "$CLONE_DIR/skills/ctxGuard/SKILL.md" "$target" && return 0
    skill_sha_was_shipped "$(file_sha "$target")" || skill_blob_in_clone_history "$target"
}

skill_is_ours() {
    skill_matches_record || skill_links_into_brew || skill_matches_shipped_version
}

record_skill() {
    mkdir -p "$STATE_DIR"
    printf '%s  %s\n' "$(file_sha "$SKILL_DIR/SKILL.md")" SKILL.md > "$SKILL_MANIFEST"
}

newest_skill_backup() {
    local backup newest=""
    for backup in "$SKILL_DIR"/SKILL.md.bak.*; do
        [ -f "$backup" ] && newest="$backup"
    done
    printf '%s' "$newest"
}

restore_skill_backup() {
    local backup
    backup=$(newest_skill_backup)
    [ -n "$backup" ] || return 0
    mv "$backup" "$SKILL_DIR/SKILL.md"
    ok "Put back the SKILL.md that was there before install ($backup)"
}

remove_skill() {
    local target="$SKILL_DIR/SKILL.md"
    [ -e "$target" ] || [ -L "$target" ] || return 0
    if skill_is_ours; then
        rm -f "$target"
        ok "Removed /ctxGuard skill ($SKILL_DIR)"
        restore_skill_backup
        rmdir "$SKILL_DIR" 2>/dev/null || true
    else
        warn "$target is not the copy we installed (or was changed since); left as is"
    fi
}

record_created_dir() {
    [ -d "$1" ] && return 0
    mkdir -p "$STATE_DIR"
    printf '%s\n' "$1" >> "$CREATED_DIRS_FILE"
}

record_created_dirs() {
    local dir
    for dir in "$HOME/.claude/scripts" "$HOOKS_DIR" "$BIN_DIR" "$HOME/.claude/skills" "$SKILL_DIR"; do
        record_created_dir "$dir"
    done
}

created_dirs_deepest_first() {
    [ -f "$CREATED_DIRS_FILE" ] || return 0
    awk 'NF && !seen[$0]++ { print length($0) "\t" $0 }' "$CREATED_DIRS_FILE" | sort -rn | cut -f2-
}

remove_created_dir() {
    case "$1" in
        "$HOME/.claude/"*) ;;
        *) return 0 ;;
    esac
    if rmdir "$1" 2>/dev/null; then
        ok "Removed empty directory $1"
    fi
}

remove_created_dirs() {
    local dir
    while IFS= read -r dir; do
        remove_created_dir "$dir"
    done < <(created_dirs_deepest_first)
}

stop_running_helpers() {
    if ! load_dashboard_restart; then
        warn "Could not check for a running dashboard server or idle-compact worker, so none was stopped. Stop them by hand: ctx-guard dashboard stop, and end any process running idle-compact --worker."
        return 0
    fi
    dashboard_stop_for_uninstall
    idle_compact_stop_workers
}

do_uninstall() {
    info "Uninstalling context-guard..."
    detect_legacy_install
    fetch_uninstall_clone
    stop_running_helpers
    load_hook_lists || true
    remove_hook_scripts
    remove_bin_scripts
    remove_dashboard_files
    remove_dashboard_service
    if [ -f "$SETTINGS_FILE" ]; then
        remove_settings_entries
    fi
    remove_compiled_hooks
    remove_installed_version_file
    remove_old_mlx
    remove_shared_files
    remove_tray_app
    remove_skill
    remove_created_dirs
    remove_bin_dir_from_windows_path
    retire_state_dir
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

place_hook_file() {
    local name="$1" mode="$2" target="$HOOKS_DIR/$1"
    [ -L "$target" ] && rm -f "$target"
    cp "$CLONE_DIR/hooks/$name" "$target"
    chmod "$mode" "$target"
    record_hook "$name"
}

install_hook_file() {
    local name="$1" mode="$2" target="$HOOKS_DIR/$1"
    if [ ! -f "$CLONE_DIR/hooks/$name" ]; then
        info "$name is listed but not in this release; skipped"
        return 0
    fi
    if [ ! -e "$target" ] || hook_is_replaceable "$name"; then
        place_hook_file "$name" "$mode"
    else
        warn "$target exists and is not ours; left as is, and its settings.json entry is not changed"
    fi
}

install_listed_files() {
    local mode="$1" name
    shift
    for name in "$@"; do
        install_hook_file "$name" "$mode"
    done
}

install_hooks() {
    info "Installing hook scripts..."
    mkdir -p "$HOOKS_DIR"
    install_listed_files 644 ${SHARED_MODULES[@]+"${SHARED_MODULES[@]}"}
    install_listed_files 755 ${CORE_HOOKS[@]+"${CORE_HOOKS[@]}"} ${HOOK_TOOLS[@]+"${HOOK_TOOLS[@]}"}
    ok "Core hooks installed"
    install_bin_scripts
}

python3_works() {
    ! is_macos_python_stub python3 || return 1
    python3 -c '' >/dev/null 2>&1
}

use_windows_shebang() {
    is_windows && ! python3_works || return 0
    head -n 1 "$1" | grep -q '^#!/usr/bin/env python3' || return 0
    { echo '#!/usr/bin/env python'; tail -n +2 "$1"; } > "$1.tmp"
    mv "$1.tmp" "$1"
    chmod 755 "$1"
}

# ctx-guard.cmd lets CMD and PowerShell, which cannot run the extensionless ctx-guard script, find it
# through PATHEXT. It runs the Python found at install time, or ctx-guard-cli.exe once that Python is gone.
windows_shim_text() {
    printf '@echo off\r\n'
    printf 'rem context-guard: lets CMD and PowerShell run ctx-guard. Written by install.sh.\r\n'
    if ! $COMPILED_ONLY && [ -n "$PYTHON_BIN" ]; then
        printf 'if not exist "%s" goto compiled\r\n' "$(windows_path "$PYTHON_BIN")"
        printf '"%s" "%%~dp0ctx-guard" %%*\r\n' "$(windows_path "$PYTHON_BIN")"
        printf 'exit /b\r\n'
        printf ':compiled\r\n'
    fi
    printf '"%%~dp0ctx-guard-cli.exe" %%*\r\n'
}

install_windows_shim() {
    is_windows || return 0
    if [ -f "$CMD_SHIM" ] && ! grep -qE 'context-guard|claude-ctx-guard' "$CMD_SHIM"; then
        warn "$CMD_SHIM exists and is not ours; left as is"
        return 0
    fi
    windows_shim_text > "$CMD_SHIM"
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
        if [ -f "$BIN_DIR/$script" ] && ! grep -qE 'context-guard|claude-ctx-guard' "$BIN_DIR/$script"; then
            warn "$BIN_DIR/$script exists and is not ours; left as is"
            continue
        fi
        cp "$(bin_script_source "$script")" "$BIN_DIR/$script"
        chmod 755 "$BIN_DIR/$script"
        use_windows_shebang "$BIN_DIR/$script"
    done
    install_windows_shim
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
    install_dashboard_service
    ok "Dashboard installed to $DASHBOARD_DIR (run: ctx-guard dashboard)"
}

# Linux only: a user systemd unit so the dashboard survives reboots.
# macOS/Windows get the tray app instead; without systemd the dashboard
# still starts on demand with `ctx-guard dashboard start`.
install_dashboard_service() {
    is_windows && return 0
    [ "$(uname -s)" = Linux ] || return 0
    command -v systemctl >/dev/null 2>&1 || return 0
    local unit="$HOME/.config/systemd/user/context-guard-dashboard.service"
    mkdir -p "$(dirname "$unit")" || return 0
    cat > "$unit" <<EOF
[Unit]
Description=context-guard dashboard
After=network.target

[Service]
Type=simple
ExecStart=$HOME/.claude/scripts/bin/ctx-guard dashboard --port 8765
Restart=on-failure
RestartSec=5

[Install]
WantedBy=default.target
EOF
    systemctl --user daemon-reload 2>/dev/null || return 0
    systemctl --user enable --now context-guard-dashboard.service 2>/dev/null \
        && ok "Dashboard autostart enabled (systemd user unit)" \
        || warn "Dashboard unit written but not started; run: systemctl --user enable --now context-guard-dashboard"
}

remove_dashboard_service() {
    is_windows && return 0
    [ "$(uname -s)" = Linux ] || return 0
    command -v systemctl >/dev/null 2>&1 || return 0
    systemctl --user disable --now context-guard-dashboard.service 2>/dev/null || true
    rm -f "$HOME/.config/systemd/user/context-guard-dashboard.service"
    systemctl --user daemon-reload 2>/dev/null || true
}

# ─── Optional compiled Rust hooks ─────────────────────────────────────

rust_python() {
    if $COMPILED_ONLY; then echo ""; else echo "${PYTHON_BIN:-}"; fi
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

python_source_hint() {
    if is_windows; then
        echo "https://www.python.org/downloads/windows/, ticking \"Add python.exe to PATH\""
    else
        echo "brew install python3, or your package manager"
    fi
}

gh_source_hint() {
    if is_windows; then
        echo "winget install GitHub.cli"
    else
        echo "brew install gh, or your package manager"
    fi
}

compiled_fix_choices() {
    echo "sign in to GitHub with gh auth login so the prebuilt hooks can be checked (get gh with: $(gh_source_hint)), install Python 3 ($(python_source_hint)), or install Rust (https://rustup.rs). CTX_GUARD_ALLOW_UNVERIFIED=1 uses the prebuilt hooks without the check"
}

no_python_hint() {
    echo "Python 3 was not found, so the hooks can only run compiled. $1. Do one of these, then run the installer again: $(compiled_fix_choices)"
}

rust_source_hint() {
    if is_windows; then
        echo "https://rustup.rs"
    else
        echo "brew install rust"
    fi
}

note_cargo_state() {
    if rust_cargo_too_old; then
        warn "$(rust_old_cargo_note); without a prebuilt release the Python hooks run"
    elif ! rust_cargo_available; then
        info "cargo not found — without a prebuilt release the Python hooks run. Install with: $(rust_source_hint)"
    fi
}

require_compiled_hooks() {
    local missing
    $COMPILED_ONLY || return 0
    missing=$(missing_compiled_hooks)
    [ -z "$missing" ] || fail "$(no_python_hint "These compiled hooks could not be installed: $missing")"
    ok "All compiled hooks are in place, so the hooks run without Python"
}

install_rust_filter() {
    if ! load_rust_helpers; then
        $COMPILED_ONLY && fail "$(no_python_hint "This checkout has no compiled hook sources")"
        info "No compiled hook sources in this checkout — skipping"
        return 0
    fi
    info "Installing compiled hooks (${RUST_BINARIES[*]}): prebuilt from the release, else built with cargo..."
    note_cargo_state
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

skill_needs_backup() {
    local target="$SKILL_DIR/SKILL.md"
    [ -e "$target" ] || [ -L "$target" ] || return 1
    cmp -s "$1" "$target" && return 1
    ! skill_is_ours
}

install_skill() {
    local skill_src="$CLONE_DIR/skills/ctxGuard/SKILL.md"
    local skill_target="$SKILL_DIR/SKILL.md"

    if [ ! -f "$skill_src" ]; then
        warn "Skill file not found at $skill_src — skipping /ctxGuard skill installation"
        return
    fi

    info "Installing /ctxGuard skill..."
    mkdir -p "$SKILL_DIR"

    if skill_needs_backup "$skill_src"; then
        backup_file "$skill_target" || fail "Could not back up $skill_target"
        warn "$skill_target was not our copy; saved it next to the new one as SKILL.md.bak.*"
    fi
    if [ -L "$skill_target" ] || [ -f "$skill_target" ]; then
        rm -f "$skill_target"
    fi

    cp "$skill_src" "$skill_target"
    record_skill
    ok "/ctxGuard skill installed at $SKILL_DIR"
}

create_dirs() {
    info "Creating state directories..."
    mkdir -p "$STATE_DIR/spill" "$SIGNALS_DIR" "$HOOKS_DIR/.ctxwarn-state"
    ok "State directories ready"
}

# ─── Tray app (macOS) ────────────────────────────────────────────────

TRAY_APP_NAME="CtxGuard.app"
DASHBOARD_STOP_DONE=false
TRAY_STARTED=false
TRAY_LABEL="com.ctxguard.tray"
TRAY_PLIST_NAME="$TRAY_LABEL.plist"
TRAY_PLIST_DEST="$HOME/Library/LaunchAgents/$TRAY_PLIST_NAME"
TRAY_BUNDLE_ID="com.dimcher.ctx-guard"
TRAY_BINARY="Contents/MacOS/ctx-guard-desktop"
TRAY_ASSET="ctx-guard-tray-macos.zip"
TRAY_REPO="dimcher/context-guard"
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

tray_is_unrecorded_ours() {
    local app="$1"
    [ -f "$app/$TRAY_BINARY" ] && [ ! -L "$app" ] || return 1
    [ -z "$(tray_recorded_path || true)" ] || return 1
    tray_path_is_under_home "$app" || return 1
    [ "$(tray_bundle_id "$app")" = "$TRAY_BUNDLE_ID" ]
}
tray_path_is_under_home() {
    case "$1" in
        "$HOME"/*) return 0 ;;
    esac
    return 1
}
tray_dest_is_ours() {
    tray_is_ours "$1" || tray_is_unrecorded_ours "$1"
}
tray_app_is_in_this_home() {
    tray_path_is_under_home "$1" || tray_dest_is_ours "$1"
}

escape_ere() {
    printf '%s' "$1" | sed 's/[][\\.^$*+?(){}|]/\\&/g'
}
tray_stop_app() {
    tray_app_is_in_this_home "$1" || return 0
    pkill -f "^$(escape_ere "$1/$TRAY_BINARY")" 2>/dev/null || true
}

tray_delete_app() {
    case "$1" in
        */"$TRAY_APP_NAME") rm -rf -- "${1:?}" ;;
        *) return 1 ;;
    esac
}

tray_clear_dest() {
    local dest="$1"
    [ -e "$dest" ] || [ -L "$dest" ] || return 0
    if ! tray_dest_is_ours "$dest"; then
        warn "$dest was not installed by this installer, so it was left as is and the tray app was not installed. Remove that app by hand and run the installer again"
        return 1
    fi
    tray_stop_app "$dest"
    tray_delete_app "$dest"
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
        TRAY_STARTED=true
        ok "Tray app started; it starts again at login (log: $TRAY_LOG)"
    else
        warn "Could not register the tray app with launchd. Run: launchctl bootstrap $(tray_domain) $TRAY_PLIST_DEST"
    fi
}

load_dashboard_restart() {
    declare -f dashboard_stop_for_upgrade >/dev/null && return 0
    [ -f "$CLONE_DIR/scripts/dashboard-restart.sh" ] || return 1
    source "$CLONE_DIR/scripts/dashboard-restart.sh"
}

stop_old_dashboard_server() {
    $DASHBOARD_STOP_DONE && return 0
    load_dashboard_restart || return 0
    DASHBOARD_STOP_DONE=true
    dashboard_stop_for_upgrade
}

restart_dashboard_after_install() {
    stop_old_dashboard_server
    declare -f dashboard_finish_restart >/dev/null || return 0
    dashboard_finish_restart "$TRAY_STARTED"
}

tray_resume() {
    [ -f "$TRAY_PLIST_DEST" ] && tray_bootstrap
    return 0
}
tray_install_from() {
    local dir
    dir=$(tray_pick_install_dir)
    tray_unload
    stop_old_dashboard_server
    tray_place "$1" "$dir" || { warn "Could not install $TRAY_APP_NAME into $dir"; tray_resume; return 0; }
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
    is_windows && { install_windows_tray; return 0; }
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
    is_windows && { remove_windows_tray; return 0; }
    tray_supported || return 0
    info "Removing the CtxGuard tray app..."
    tray_unload
    tray_remove_plist
    tray_warn_unrecorded_app
    tray_remove_recorded_app
    rm -f "$TRAY_MANIFEST"
}

# ─── Tray app (Windows) ──────────────────────────────────────────────

WTRAY_ASSET="ctx-guard-tray-windows.zip"
WTRAY_EXE_NAME="CtxGuard.exe"
WTRAY_BUILT_NAME="ctx-guard-desktop.exe"
WTRAY_RUN_KEY='HKCU\Software\Microsoft\Windows\CurrentVersion\Run'
WTRAY_RUN_VALUE="CtxGuard"
WTRAY_SOURCE_EXE=""

# Git Bash rewrites arguments that start with a slash (reg's /v) unless told not to.
wtray_native() {
    MSYS2_ARG_CONV_EXCL='*' "$@"
}

wtray_install_dir() {
    local base="${LOCALAPPDATA:-}"
    [ -n "$base" ] || base="$HOME/AppData/Local"
    mixed_path "$base/Programs/CtxGuard"
}

wtray_is_ours() {
    local exe="$1" sha
    [ -f "$exe" ] && [ ! -L "$exe" ] || return 1
    sha=$(tray_recorded_sha) || return 1
    [ "$(tray_recorded_path)" = "$exe" ] && [ -n "$sha" ] && [ "$sha" = "$(file_sha "$exe")" ]
}

wtray_record() {
    local staged
    mkdir -p "$STATE_DIR"
    staged=$(mktemp "$TRAY_MANIFEST.XXXXXX") || return 1
    printf '%s  %s\n' "$(file_sha "$1")" "$1" > "$staged"
    mv -f "$staged" "$TRAY_MANIFEST"
}

wtray_pids_script_head() {
    cat <<'PS'
Add-Type -Namespace W -Name L -MemberDefinition '[DllImport("kernel32.dll", CharSet=CharSet.Unicode)] public static extern uint GetLongPathName(string s, System.Text.StringBuilder b, uint n);'
function Long($p) { $b = New-Object System.Text.StringBuilder 1024; if ([W.L]::GetLongPathName($p, $b, 1024) -gt 0) { $b.ToString() } else { $p } }
PS
}

wtray_pids_script_tail() {
    echo 'Get-Process -Name CtxGuard -ErrorAction SilentlyContinue | Where-Object { $_.Path -and ((Long $_.Path) -eq $t) } | ForEach-Object { $_.Id }'
}

wtray_pids_script() {
    local quote="'"
    wtray_pids_script_head
    printf '$t = Long %s%s%s\n' "$quote" "${1//$quote/$quote$quote}" "$quote"
    wtray_pids_script_tail
}

wtray_pids() {
    wtray_native powershell -NoProfile -NonInteractive -Command - 2>/dev/null \
        < <(wtray_pids_script "$(windows_path "$1")") | tr -d '\r' | grep -E '^[0-9]+$' || true
}

wtray_kill_tree() {
    wtray_native taskkill /PID "$1" /T /F >/dev/null 2>&1 || true
}

wtray_stop() {
    local pid
    for pid in $(wtray_pids "$1"); do
        wtray_kill_tree "$pid"
    done
}

wtray_delete_exe() {
    local exe="$1" tries=0
    while [ -e "$exe" ] && [ "$tries" -lt 5 ]; do
        rm -f -- "$exe" 2>/dev/null || sleep 1
        tries=$((tries + 1))
    done
    [ ! -e "$exe" ]
}

wtray_move_aside() {
    local stale="$STATE_DIR/.stale"
    mkdir -p "$stale" || return 1
    mv "$1" "$stale/$WTRAY_EXE_NAME.$(date +%Y%m%d%H%M%S)" || return 1
    warn "$1 was not installed by this installer; moved it to $stale"
}

wtray_rename_retry() {
    local from="$1" to="$2" tries=0
    while [ "$tries" -lt 5 ]; do
        mv -f -- "$from" "$to" 2>/dev/null && return 0
        sleep 1
        tries=$((tries + 1))
    done
    return 1
}

wtray_retire_old() {
    local dest="$1" backup="$2"
    [ -e "$dest" ] || [ -L "$dest" ] || return 0
    wtray_stop "$dest"
    if wtray_is_ours "$dest"; then
        wtray_rename_retry "$dest" "$backup"
    else
        wtray_move_aside "$dest"
    fi
}

wtray_restore_old() {
    local backup="$1" dest="$2"
    [ -e "$backup" ] || return 0
    rm -f -- "$dest"
    wtray_rename_retry "$backup" "$dest"
}

wtray_place() {
    local src="$1" dir="$2" dest="$2/$WTRAY_EXE_NAME"
    local staged="$2/.$WTRAY_EXE_NAME.new" backup="$2/.$WTRAY_EXE_NAME.old"
    mkdir -p "$dir" || return 1
    rm -f -- "$staged" "$backup"
    cp "$src" "$staged" || { rm -f -- "$staged"; return 1; }
    wtray_retire_old "$dest" "$backup" || { rm -f -- "$staged"; wtray_restore_old "$backup" "$dest"; return 1; }
    if mv "$staged" "$dest" && wtray_record "$dest"; then
        rm -f -- "$backup"
        return 0
    fi
    rm -f -- "$staged"
    wtray_restore_old "$backup" "$dest"
    return 1
}

wtray_run_data() {
    printf '"%s"' "$(windows_path "$1")"
}

wtray_lower() {
    printf '%s' "$1" | tr '[:upper:]' '[:lower:]'
}

wtray_autostart_set() {
    wtray_native reg add "$WTRAY_RUN_KEY" /v "$WTRAY_RUN_VALUE" /t REG_SZ /d "$(wtray_run_data "$1")" /f >/dev/null 2>&1
}

wtray_autostart_value() {
    wtray_native reg query "$WTRAY_RUN_KEY" /v "$WTRAY_RUN_VALUE" 2>/dev/null \
        | sed -n "s/^[[:space:]]*${WTRAY_RUN_VALUE}[[:space:]][[:space:]]*REG_[A-Z_]*[[:space:]][[:space:]]*//p" | tr -d '\r'
}

wtray_autostart_is_ours() {
    local value
    value=$(wtray_autostart_value)
    [ -n "$value" ] && [ "$(wtray_lower "$value")" = "$(wtray_lower "$(wtray_run_data "$1")")" ]
}

wtray_autostart_remove() {
    local exe
    exe=$(tray_recorded_path || true)
    [ -n "$exe" ] && wtray_autostart_is_ours "$exe" || return 0
    if wtray_native reg delete "$WTRAY_RUN_KEY" /v "$WTRAY_RUN_VALUE" /f >/dev/null 2>&1; then
        ok "Removed the tray app start at login entry"
    fi
}

wtray_start() {
    local exe="$1"
    if WTRAY_TARGET=$(windows_path "$exe") powershell -NoProfile -NonInteractive -Command \
        'Start-Process -FilePath $env:WTRAY_TARGET' >/dev/null 2>&1; then
        TRAY_STARTED=true
        ok "Tray app started; it starts again at login"
        info "Windows keeps new tray icons in the ^ overflow next to the clock. Drag the CtxGuard icon onto the taskbar to keep it in view"
    else
        warn "Could not start the tray app. Run: $exe"
    fi
}

wtray_extract() {
    if command -v unzip >/dev/null 2>&1; then
        unzip -q -o "$1" -d "$2" 2>/dev/null
    else
        WTRAY_ZIP=$(windows_path "$1") WTRAY_DEST=$(windows_path "$2") powershell -NoProfile -NonInteractive -Command \
            'Expand-Archive -LiteralPath $env:WTRAY_ZIP -DestinationPath $env:WTRAY_DEST -Force' >/dev/null 2>&1
    fi
}

wtray_is_program() {
    [ -f "$1" ] && [ "$(head -c 2 "$1")" = "MZ" ]
}

wtray_unpack() {
    local zip="$1" dest="$2"
    mkdir -p "$dest"
    wtray_extract "$zip" "$dest" || { warn "The tray app archive could not be unpacked"; return 1; }
    if [ "$(ls -A "$dest")" != "$WTRAY_EXE_NAME" ] || ! wtray_is_program "$dest/$WTRAY_EXE_NAME"; then
        warn "The tray app archive was rejected"
        return 1
    fi
}

wtray_download() {
    local tag="$1" work="$2"
    curl -fsSL --proto =https --max-time 300 -o "$work/$WTRAY_ASSET" \
        "https://github.com/$TRAY_REPO/releases/download/$tag/$WTRAY_ASSET" 2>/dev/null \
        || { info "Release $tag has no prebuilt tray app"; return 1; }
    tray_provenance_ok "$work/$WTRAY_ASSET" || return 1
    wtray_unpack "$work/$WTRAY_ASSET" "$work/unpacked" || return 1
    WTRAY_SOURCE_EXE="$work/unpacked/$WTRAY_EXE_NAME"
}

wtray_cargo_build() {
    (cd "$1" && CARGO_TARGET_DIR="$1/target" cargo build --release --locked) >"$2" 2>&1
}

wtray_build_locally() {
    local src="$CLONE_DIR/desktop/src-tauri" log="$1/tray-build.log" exe
    exe="$src/target/release/$WTRAY_BUILT_NAME"
    tray_build_allowed && command -v cargo >/dev/null 2>&1 || return 1
    with_spinner "Building the tray app with cargo (takes a few minutes)..." wtray_cargo_build "$src" "$log" \
        || { warn "The tray app build failed; see $log"; tail -n 20 "$log" >&2; return 1; }
    wtray_is_program "$exe" || { warn "The tray app build did not produce $WTRAY_BUILT_NAME"; return 1; }
    WTRAY_SOURCE_EXE="$exe"
}

wtray_obtain() {
    local work="$1" tag
    tag=$(tray_release_tag || true)
    if [ -n "$tag" ] && wtray_download "$tag" "$work"; then
        return 0
    fi
    wtray_build_locally "$work"
}

wtray_install_from() {
    local dir exe
    dir=$(wtray_install_dir)
    exe="$dir/$WTRAY_EXE_NAME"
    wtray_place "$1" "$dir" || { warn "Could not install $WTRAY_EXE_NAME into $dir"; return 0; }
    ok "Installed $WTRAY_EXE_NAME to $dir"
    wtray_autostart_set "$exe" || warn "Could not register the tray app to start at login"
    wtray_start "$exe"
}

wtray_explain_skip() {
    warn "Tray app not installed: the prebuilt Windows app could not be downloaded and cargo is not available"
    warn "The download is skipped when gh is not signed in (its build provenance cannot be checked): run gh auth login, or set CTX_GUARD_ALLOW_UNVERIFIED=1 to accept it unverified"
    warn "To build it here: install Rust (rustup) with the Visual Studio C++ build tools, then run the installer again"
}

install_windows_tray() {
    tray_wanted || { info "Tray app skipped (--no-tray)"; return 0; }
    local work
    work=$(mktemp -d)
    if wtray_obtain "$work"; then
        wtray_install_from "$WTRAY_SOURCE_EXE"
    else
        wtray_explain_skip
    fi
    rm -rf -- "${work:?}"
}

wtray_remove_recorded_exe() {
    local exe
    exe=$(tray_recorded_path || true)
    [ -n "$exe" ] && [ -e "$exe" ] || return 0
    if wtray_is_ours "$exe"; then
        wtray_stop "$exe"
        if wtray_delete_exe "$exe"; then
            ok "Removed $exe"
            rmdir "$(dirname "$exe")" 2>/dev/null || true
        fi
    else
        warn "$exe changed since it was installed; left as is"
    fi
}

remove_windows_tray() {
    info "Removing the CtxGuard tray app..."
    wtray_autostart_remove
    wtray_remove_recorded_exe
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
    CTX_GUARD_KEEP_HOOKS=$(kept_hook_names) settings_tool "$PYTHON_BIN" "$HOOKS_DIR/ctx_guard_settings.py" "$SETTINGS_FILE" "$HOOKS_DIR" "$PYTHON_BIN" || status=$?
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
    "$PYTHON_BIN" -c '
import json, sys
with open(sys.argv[1]) as f:
    hooks = json.load(f).get("hooks", {})
missing = [e for e in ("PreToolUse", "PostToolUse", "UserPromptSubmit", "Notification") if e not in hooks]
sys.exit(1 if missing else 0)
' "$SETTINGS_FILE" 2>/dev/null
}

verify_failed() {
    echo -e "${RED}[FAIL]${NC} $*"
    VERIFY_ERRORS=$((VERIFY_ERRORS + 1))
}

smoke_test_compiled_hooks() {
    local binary before=$VERIFY_ERRORS
    if ! load_rust_helpers; then
        info "No compiled hook helpers in this checkout; skipping the compiled start-up checks"
        return 0
    fi
    for binary in "${RUST_BINARIES[@]}"; do
        rust_smoke_test "$binary" "$BIN_DIR/$(rust_file "$binary")" || verify_failed "Compiled $binary failed its start-up check"
    done
    if [ "$VERIFY_ERRORS" -eq "$before" ]; then
        ok "Compiled hooks passed their start-up checks"
    fi
}

hook_compiles() {
    "$PYTHON_BIN" -c 'import sys; compile(open(sys.argv[1], "rb").read(), sys.argv[1], "exec")' "$1" 2>/dev/null
}

check_hook_syntax() {
    local hook
    if $COMPILED_ONLY; then
        info "Python 3 not found: skipping the Python syntax check of the hook scripts"
        return 0
    fi
    for hook in ${CORE_HOOKS[@]+"${CORE_HOOKS[@]}"}; do
        hook_left_alone "$hook" && continue
        if [ -f "$HOOKS_DIR/$hook" ] && ! hook_compiles "$HOOKS_DIR/$hook"; then
            verify_failed "Syntax error in $hook"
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

run_suite_without_installer_settings() {
    env -u CTX_GUARD_REF -u CTX_GUARD_BUILD -u CTX_GUARD_CLONE_DIR -u CTX_GUARD_CLONE_ROOT -u CTX_GUARD_REEXEC \
        -u CTX_GUARD_NO_TRAY -u CTX_GUARD_NO_PATH -u CTX_GUARD_COMPILED "$@"
}

run_test_suite() {
    if is_windows; then
        info "Test suite skipped on Windows: it targets macOS and Linux"
    elif $COMPILED_ONLY; then
        info "Test suite skipped: it needs Python 3"
    elif [ -d "$CLONE_DIR/tests" ]; then
        info "Running test suite..."
        if run_suite_without_installer_settings "$PYTHON_BIN" -m unittest discover -s "$CLONE_DIR/tests" -v 2>&1; then
            ok "All tests passed"
        else
            verify_failed "Some tests failed"
        fi
    fi
}

check_hooks_executable() {
    local hook
    for hook in ${CORE_HOOKS[@]+"${CORE_HOOKS[@]}"}; do
        [ -f "$CLONE_DIR/hooks/$hook" ] || continue
        hook_left_alone "$hook" && continue
        [ -x "$HOOKS_DIR/$hook" ] || verify_failed "Hook not executable: $HOOKS_DIR/$hook"
    done
}

check_settings_wired() {
    if [ ! -f "$SETTINGS_FILE" ]; then
        verify_failed "settings.json not found"
    elif ! settings_has_our_events; then
        verify_failed "settings.json missing hook entries"
    fi
}

check_state_dirs() {
    local dir
    for dir in "$STATE_DIR" "$SIGNALS_DIR"; do
        [ -d "$dir" ] || verify_failed "Missing directory: $dir"
    done
}

verify_install() {
    info "Verifying installation..."
    VERIFY_ERRORS=0
    check_hooks_executable
    check_hook_syntax
    check_settings_wired
    check_state_dirs
    run_hook_checks
    if $VERIFY_ONLY; then
        run_test_suite
    fi
    if [ "$VERIFY_ERRORS" -eq 0 ]; then
        ok "Installation verified successfully"
    else
        fail "$VERIFY_ERRORS verification check(s) failed"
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
    if [ -n "$PATH_RC" ] && is_windows; then
        echo "The commands above run in Git Bash: open a new Git Bash window to use them."
        echo ""
        return 0
    fi
    if [ -n "$PATH_RC" ]; then
        echo "Open a new terminal (or run: source $PATH_RC) to use ctx-guard."
        echo ""
        return 0
    fi
    echo "$BIN_DIR is not on your PATH, so ctx-guard and the commands above need their full path."
    echo "To fix it, add this line to your shell rc file (~/.zshrc, ~/.bashrc, or ~/.config/fish/config.fish):"
    echo "  export PATH=\"\$HOME/.claude/scripts/bin:\$PATH\""
    echo ""
}

print_windows_path_hint() {
    is_windows || return 0
    if $WINDOWS_PATH_ON; then
        echo "ctx-guard also runs in CMD and PowerShell: open a new window to use it there."
    else
        echo "In CMD and PowerShell run ctx-guard as \"$(windows_path "$CMD_SHIM")\"."
    fi
    echo "Web dashboard: run ctx-guard dashboard start, then open http://127.0.0.1:8765"
    echo ""
}

print_uninstall_hint() {
    if is_windows; then
        echo "To uninstall, in CMD:  set CTX_GUARD_INSTALL_ARGS=--uninstall"
        echo "               then run the same PowerShell command, then: set CTX_GUARD_INSTALL_ARGS="
        echo '               In PowerShell use $env:CTX_GUARD_INSTALL_ARGS='"'"'--uninstall'"'"' instead of set.'
        echo "               In Git Bash: curl -fsSL .../install.sh | bash -s -- --uninstall"
        return 0
    fi
    echo "To uninstall:  curl -fsSL .../install.sh | bash -s -- --uninstall"
}

print_no_python_note() {
    $COMPILED_ONLY || return 0
    echo "Python 3 was not found: the hooks, context-base, context-guard-config, the web dashboard and"
    echo "the ctx-guard command run as compiled binaries. A ctx-guard subcommand whose tool has no compiled"
    echo "build says it needs Python 3; install it and run the installer again to get the full set."
    echo ""
}

print_windows_compiled_hint() {
    is_windows || return 0
    [ ! -f "$BIN_DIR/ctx-guard-cli.exe" ] || return 0
    echo "Compiled hooks: not installed, the Python hooks run. To get the faster compiled ones, do one of"
    echo "these, then run the install command again: gh auth login; set CTX_GUARD_ALLOW_UNVERIFIED=1 to"
    echo "skip the build check; or install or update Rust from https://rustup.rs (rustup update)."
    echo ""
}

idle_compact_summary_line() {
    if is_windows; then
        printf '  - %-16s (%s)\n' idle-compact "off on Windows: Claude Code's own idle compaction runs"
        return 0
    fi
    summary_line idle-compact "Notification auto-compaction"
}

summary_line() {
    if hook_left_alone "$1"; then
        printf '  - %-16s (your own copy, left as is)\n' "$1"
    else
        printf '  ✓ %-16s (%s)\n' "$1" "$2"
    fi
}

print_summary() {
    local version
    version=$(installed_version)
    echo ""
    echo -e "${CYAN}=== Installation Complete ===${NC}"
    echo -e "${GREEN}Version: ${version}${NC}"
    echo ""
    echo "Installed components:"
    summary_line context-guard "PreToolUse Read and image capping"
    summary_line bash-budget "PostToolUse Bash output capping"
    summary_line output-budget "PostToolUse MCP result capping"
    summary_line ctxwarn "UserPromptSubmit context warnings"
    summary_line ctx-status "UserPromptSubmit /ctx-status command"
    idle_compact_summary_line
    summary_line calibrate-thresholds "cross-session calibration"
    summary_line health-dashboard "system health reporting"
    summary_line context-base "what fills the context at start and after a compact"
    summary_line session-snapshot "Stop token snapshots for the dashboard"
    summary_line recall "UserPromptSubmit excerpts from before a compact, off by default"
    echo ""
    echo "State directory:  $STATE_DIR"
    echo "Settings file:    $SETTINGS_FILE"
    echo "Log file:         $STATE_DIR/log.jsonl"
    if $COMPILED_ONLY; then
        echo "Hooks run as:     compiled binaries (no Python needed)"
    else
        echo "Hooks run as:     Python hooks${PYTHON_BIN:+ ($PYTHON_BIN)}"
    fi
    echo ""
    echo "Quick start:"
    echo "  /ctx-status               # show context size, version, hook health"
    echo "  ctx-guard update          # update hooks, dashboard and tray in one command"
    echo "  ctx-guard uninstall       # remove the hooks (state kept, --purge deletes it)"
    echo "  health-dashboard          # check system health"
    echo "  context-base              # what fills the context before any work"
    echo "  calibrate-thresholds      # calibrate after 5+ sessions"
    echo "  ctx-guard dashboard       # open the web dashboard"
    echo ""
    print_path_hint
    print_windows_path_hint
    print_no_python_note
    print_windows_compiled_hint
    print_uninstall_hint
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
        require_hook_lists
        verify_install
        exit 0
    fi

    clone_repo
    require_hook_lists
    detect_legacy_install
    remove_old_mlx
    record_created_dirs
    install_hooks
    install_version_file
    install_rust_filter
    if $WITH_SKILL || ! $NO_SKILL; then
        install_skill
    fi
    create_dirs
    install_tray_app
    restart_dashboard_after_install
    merge_settings
    add_bin_dir_to_path
    add_bin_dir_to_windows_path
    verify_install
    print_summary

    # Cleanup
    remove_clone_root
}

main "$@"