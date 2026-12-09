#!/usr/bin/env bash
# claude-ctx-guard installer
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/dimcher/claude-ctx-guard/main/install.sh | bash
#   ./install.sh                    # interactive (asks which features to enable)
#   ./install.sh --non-interactive  # defaults: hooks only
#   ./install.sh --verify           # run test suite against installed copy
#   ./install.sh --uninstall        # remove hooks and hook config

set -euo pipefail

REPO_URL="https://github.com/dimcher/claude-ctx-guard.git"
HOOKS_DIR="$HOME/.claude/scripts/hooks"
BIN_DIR="$HOME/.claude/scripts/bin"
CORE_HOOKS=(idle-compact context-guard context-guard-filter ctxwarn bash-budget output-budget calibrate-thresholds health-dashboard context-base)
BIN_SCRIPTS=(shrink claude-roomy)
SHARED_FILES=(ctx_guard_config.py ctx_guard_settings.py ctx_guard_trim_check.py ctx_guard_compact_points.py claude-ctx-guard-config)
PYTHON_BIN=""
STATE_DIR="$HOME/.claude/context-guard"
SIGNALS_DIR="$STATE_DIR/signals"
SETTINGS_FILE="$HOME/.claude/settings.json"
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

parse_args() {
    for arg in "$@"; do
        case "$arg" in
            --interactive)     INTERACTIVE=true ;;
            --non-interactive) INTERACTIVE=false ;;
            --with-mlx|--smart-observe) warn "$arg was removed (smart score and MLX are gone), ignoring it" ;;
            --verify)          VERIFY_ONLY=true ;;
            --uninstall)       UNINSTALL=true ;;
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
        if python3 "$module" --remove "$SETTINGS_FILE"; then
            ok "Removed hook entries from settings.json"
        else
            warn "settings.json does not parse, so it was left as is; remove the claude-ctx-guard hook entries by hand"
        fi
    else
        warn "ctx_guard_settings.py not found; remove the claude-ctx-guard hook entries from $SETTINGS_FILE by hand"
    fi
}

remove_shared_files() {
    for file in "${SHARED_FILES[@]}"; do
        rm -f "$HOOKS_DIR/$file"
    done
    rm -f "$HOOKS_DIR"/__pycache__/ctx_guard_*.pyc
    for hook in "${CORE_HOOKS[@]}" mlx-signal-collector; do
        rm -f "$HOOKS_DIR/__pycache__/${hook}"cpython-*.pyc
    done
    rmdir "$HOOKS_DIR/__pycache__" 2>/dev/null || true
    rm -rf "$HOOKS_DIR/.ctxwarn-state"
}

do_uninstall() {
    info "Uninstalling claude-ctx-guard..."

    # Remove hook scripts we installed
    for hook in "${CORE_HOOKS[@]}" mlx-signal-collector; do
        if [ -f "$HOOKS_DIR/$hook" ]; then
            rm "$HOOKS_DIR/$hook"
            ok "Removed $hook"
        fi
    done
    for script in "${BIN_SCRIPTS[@]}"; do
        if [ -f "$BIN_DIR/$script" ] && grep -q "claude-ctx-guard" "$BIN_DIR/$script"; then
            rm "$BIN_DIR/$script"
            ok "Removed $script"
        fi
    done
    remove_our_binaries

    remove_old_mlx

    # Remove settings.json hook entries (merge-aware removal)
    if [ -f "$SETTINGS_FILE" ]; then
        remove_settings_entries
    fi
    remove_shared_files

    # Remove state directory
    if [ -d "$STATE_DIR" ]; then
        rm -rf "$STATE_DIR"
        ok "Removed state directory ($STATE_DIR)"
    fi

    # Remove env var from shell profiles
    for rc in "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile"; do
        if [ -f "$rc" ] && grep -q "SMART_COMPACT" "$rc"; then
            sed -i '' '/SMART_COMPACT/d' "$rc"
            ok "Removed SMART_COMPACT from $rc"
        fi
    done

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
    if [ -e "$HOOKS_DIR/mlx-signal-collector" ] || [ -L "$HOOKS_DIR/mlx-signal-collector" ]; then
        rm -f "$HOOKS_DIR/mlx-signal-collector"
        ok "Removed old mlx-signal-collector"
    fi
    rm -f "$STATE_DIR/signals/mlx.json" "$STATE_DIR/signals/idle_compact.json"
}

# ─── Clone repo ───────────────────────────────────────────────────────

clone_repo() {
    info "Cloning repository..."
    git clone --depth 1 "$REPO_URL" "$CLONE_DIR" 2>/dev/null || fail "Failed to clone $REPO_URL"
    ok "Repository cloned"
}

# ─── Install hooks ────────────────────────────────────────────────────

install_hooks() {
    info "Installing hook scripts..."
    mkdir -p "$HOOKS_DIR"

    for hook in "${CORE_HOOKS[@]}"; do
        cp "$CLONE_DIR/hooks/$hook" "$HOOKS_DIR/"
        chmod +x "$HOOKS_DIR/$hook"
    done

    # Shared config module (not executable, required by hooks and CLI)
    cp "$CLONE_DIR/hooks/ctx_guard_config.py" "$HOOKS_DIR/"
    chmod 644 "$HOOKS_DIR/ctx_guard_config.py"
    cp "$CLONE_DIR/hooks/ctx_guard_settings.py" "$HOOKS_DIR/"
    chmod 644 "$HOOKS_DIR/ctx_guard_settings.py"
    for module in ctx_guard_trim_check.py ctx_guard_compact_points.py; do
        cp "$CLONE_DIR/hooks/$module" "$HOOKS_DIR/"
        chmod 644 "$HOOKS_DIR/$module"
    done

    # CLI config tool
    cp "$CLONE_DIR/hooks/claude-ctx-guard-config" "$HOOKS_DIR/"
    chmod +x "$HOOKS_DIR/claude-ctx-guard-config"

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
    ok "Helper scripts installed to $BIN_DIR (shrink, claude-roomy)"
}

# ─── Optional compiled Rust filter ────────────────────────────────────

RUST_BINARIES=(context-guard-filter context-guard bash-budget output-budget ctxwarn)
RUST_MANIFEST="$STATE_DIR/rust-binaries.sha256"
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
    warn "$BIN_DIR/$1 was not installed by us; moved it to $STALE_DIR"
}

place_binary() {
    local binary="$1"
    if [ -e "$BIN_DIR/$binary" ] && ! is_our_binary "$binary"; then
        move_binary_aside "$binary"
    fi
    cp "$CLONE_DIR/target/release/$binary" "$BIN_DIR/$binary"
    chmod 755 "$BIN_DIR/$binary"
}

record_binaries() {
    local binary
    mkdir -p "$STATE_DIR"
    : > "$RUST_MANIFEST"
    for binary in "${RUST_BINARIES[@]}"; do
        [ -f "$BIN_DIR/$binary" ] && echo "$(file_sha "$BIN_DIR/$binary")  $binary" >> "$RUST_MANIFEST"
    done
    return 0
}

remove_our_binaries() {
    local binary
    for binary in "${RUST_BINARIES[@]}"; do
        [ -e "$BIN_DIR/$binary" ] || continue
        if is_our_binary "$binary"; then
            rm "$BIN_DIR/$binary"
            ok "Removed compiled $binary"
        else
            warn "$BIN_DIR/$binary does not match what we installed; left as is"
        fi
    done
    rm -f "$RUST_MANIFEST"
}

install_rust_filter() {
    # Optional fast path: context-guard uses ~/.claude/scripts/bin/context-guard-filter
    # if present, else falls back to the Python filter. Skip silently without cargo.
    if [ ! -f "$CLONE_DIR/rust/context-guard-filter/Cargo.toml" ]; then
        info "No Rust filter source in this checkout — skipping"
        return 0
    fi
    if ! command -v cargo >/dev/null 2>&1; then
        warn "cargo not found — skipping compiled Rust filter (Python fallback stays active). Install with: brew install rust"
        return 0
    fi
    info "Building compiled Rust binaries (${RUST_BINARIES[*]})..."
    (cd "$CLONE_DIR" && cargo build --release --quiet) || {
        warn "Rust build failed — continuing with Python fallbacks"
        return 0
    }
    mkdir -p "$BIN_DIR"
    local binary
    for binary in "${RUST_BINARIES[@]}"; do
        [ -f "$CLONE_DIR/target/release/$binary" ] || continue
        place_binary "$binary"
    done
    record_binaries
    ok "Compiled Rust binaries installed to $HOME/.claude/scripts/bin/"
}

# ─── Create state directories ────────────────────────────────────────

create_dirs() {
    info "Creating state directories..."
    mkdir -p "$STATE_DIR/spill" "$SIGNALS_DIR" "$HOOKS_DIR/.ctxwarn-state"
    ok "State directories ready"
}

# ─── Merge settings.json ─────────────────────────────────────────────

merge_settings() {
    info "Configuring settings.json..."

    # Backup existing settings
    if [ -f "$SETTINGS_FILE" ]; then
        cp "$SETTINGS_FILE" "${SETTINGS_FILE}.bak.$(date +%s)"
        ok "Backed up existing settings.json"
    fi

    mkdir -p "$(dirname "$SETTINGS_FILE")"
    if ! "$PYTHON_BIN" "$HOOKS_DIR/ctx_guard_settings.py" "$SETTINGS_FILE" "$HOOKS_DIR" "$PYTHON_BIN"; then
        fail "settings.json was not changed: it does not parse as JSON. Fix it, then run the installer again"
    fi
    ok "settings.json updated (backup saved)"
}

# ─── Self-verification ───────────────────────────────────────────────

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

    # Dry-run each hook
    echo '{"notification_type":"idle_prompt","transcript_path":"/dev/null","session_id":"test"}' | \
        "$PYTHON_BIN" "$HOOKS_DIR/idle-compact" 2>/dev/null || true
    echo '{"transcript_path":"/dev/null"}' | \
        "$PYTHON_BIN" "$HOOKS_DIR/ctxwarn" 2>/dev/null || true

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

print_summary() {
    echo ""
    echo -e "${CYAN}=== Installation Complete ===${NC}"
    echo ""
    echo "Installed components:"
    echo "  ✓ context-guard    (PreToolUse Read and image capping)"
    echo "  ✓ bash-budget      (PostToolUse Bash output capping)"
    echo "  ✓ output-budget    (PostToolUse MCP result capping)"
    echo "  ✓ ctxwarn          (UserPromptSubmit context warnings)"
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
    echo "  health-dashboard          # check system health"
    echo "  context-base              # what fills the context before any work"
    echo "  calibrate-thresholds      # calibrate after 5+ sessions"
    echo ""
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
    remove_old_mlx
    install_hooks
    install_rust_filter
    create_dirs
    merge_settings
    verify_install
    print_summary

    # Cleanup
    rm -rf "$(dirname "$CLONE_DIR")"
}

main "$@"