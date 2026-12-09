# Compiled hook install helpers, sourced by install.sh and update.sh.
# The caller sets BIN_DIR and CLONE_DIR and defines info, ok and warn.
# A file is only replaced or removed when its checksum is on our list; anything else
# with one of our names is moved to $BIN_DIR/.stale, never deleted.

RUST_BINARIES=(context-guard-filter context-guard bash-budget output-budget ctxwarn)
RUST_STATE_DIR="${RUST_STATE_DIR:-$HOME/.claude/context-guard}"
RUST_MANIFEST="$RUST_STATE_DIR/rust-binaries.sha256"
RUST_STALE_DIR="$BIN_DIR/.stale"

rust_file_sha() {
    shasum -a 256 "$1" | cut -d' ' -f1
}

rust_recorded_sha() {
    [ -f "$RUST_MANIFEST" ] && awk -v name="$1" '$2 == name {print $1}' "$RUST_MANIFEST"
}

rust_is_ours() {
    local path="$BIN_DIR/$1" recorded
    recorded=$(rust_recorded_sha "$1" || true)
    [ -f "$path" ] && [ -n "$recorded" ] && [ "$(rust_file_sha "$path")" = "$recorded" ]
}

rust_present() {
    [ -e "$BIN_DIR/$1" ] || [ -L "$BIN_DIR/$1" ]
}

rust_stale_target() {
    local base n=0
    base="$RUST_STALE_DIR/$1.$(date +%s)"
    while [ -e "$base.$n" ] || [ -L "$base.$n" ]; do
        n=$((n + 1))
    done
    echo "$base.$n"
}

rust_move_aside() {
    local binary="$1" reason="$2" target
    mkdir -p "$RUST_STALE_DIR"
    target=$(rust_stale_target "$binary")
    mv "$BIN_DIR/$binary" "$target"
    warn "$BIN_DIR/$binary $reason; moved it to $target"
}

rust_set_aside_unplaced() {
    rust_present "$1" || return 0
    if rust_is_ours "$1"; then
        rust_move_aside "$1" "could not be refreshed, so the Python hook runs instead"
    else
        rust_move_aside "$1" "was not installed by us and would shadow the Python hook"
    fi
}

rust_cargo_available() {
    command -v cargo >/dev/null 2>&1
}

rust_build_binary() {
    (cd "$CLONE_DIR" && cargo build --release --locked --quiet -p "$1")
}

rust_clear_quarantine() {
    command -v xattr >/dev/null 2>&1 && xattr -d com.apple.quarantine "$1" 2>/dev/null
    return 0
}

rust_run_limited() {
    perl -e 'alarm 10; exec @ARGV or exit 127' "$@"
}

rust_idle_compact_skipped() {
    local state="$1/.claude/context-guard"
    grep -q '"result": "skipped"' "$state/log.jsonl" 2>/dev/null && [ ! -e "$state/idle-compact.json" ]
}

rust_smoke_test() {
    local binary="$1" path="$2" scratch status=0
    scratch=$(mktemp -d)
    case "$binary" in
        context-guard-filter)
            printf 'ok\n' | HOME="$scratch" rust_run_limited "$path" "$scratch/spill" "$scratch/done" >/dev/null 2>&1 || status=$? ;;
        idle-compact)
            printf '{"notification_type":"idle_prompt"}' | HOME="$scratch" rust_run_limited "$path" >/dev/null 2>&1 || status=$?
            [ $status -ne 0 ] || rust_idle_compact_skipped "$scratch" || status=1 ;;
        *)
            printf '{}' | HOME="$scratch" rust_run_limited "$path" >/dev/null 2>&1 || status=$? ;;
    esac
    rm -r "$scratch"
    return $status
}

rust_stage_binary() {
    local binary="$1" staged
    staged=$(mktemp "$BIN_DIR/.$binary.XXXXXX") || return 1
    if cp "$CLONE_DIR/target/release/$binary" "$staged" && chmod 755 "$staged" \
        && rust_clear_quarantine "$staged" && rust_smoke_test "$binary" "$staged"; then
        echo "$staged"
        return 0
    fi
    rm -f "$staged"
    return 1
}

rust_place_binary() {
    local binary="$1" staged
    staged=$(rust_stage_binary "$binary") || return 1
    if rust_present "$binary" && ! rust_is_ours "$binary"; then
        rust_move_aside "$binary" "was not installed by us"
    fi
    mv -f "$staged" "$BIN_DIR/$binary"
}

rust_build_and_place() {
    rust_cargo_available || return 1
    rust_build_binary "$1" || { warn "$1 did not build"; return 1; }
    rust_place_binary "$1" || { warn "$1 failed its start-up check, so it was not installed"; return 1; }
}

rust_refresh_binaries() {
    local binary manifest placed=()
    mkdir -p "$BIN_DIR" "$RUST_STATE_DIR"
    manifest=$(mktemp "$RUST_STATE_DIR/.rust-binaries.XXXXXX")
    for binary in "${RUST_BINARIES[@]}"; do
        if rust_build_and_place "$binary"; then
            echo "$(rust_file_sha "$BIN_DIR/$binary")  $binary" >> "$manifest"
            placed+=("$binary")
        else
            rust_set_aside_unplaced "$binary"
        fi
    done
    mv -f "$manifest" "$RUST_MANIFEST"
    [ ${#placed[@]} -eq 0 ] || ok "Compiled hooks installed to $BIN_DIR: ${placed[*]}"
}

rust_safe_name() {
    case "$1" in
        ""|*[!a-z-]*) return 1 ;;
    esac
}

rust_remove_ours() {
    local sha name
    [ -f "$RUST_MANIFEST" ] || return 0
    while read -r sha name; do
        rust_safe_name "$name" && rust_present "$name" || continue
        if rust_is_ours "$name"; then
            rm "$BIN_DIR/$name"
            ok "Removed compiled $name"
        else
            warn "$BIN_DIR/$name does not match what we installed; left as is"
        fi
    done < "$RUST_MANIFEST"
    rm -f "$RUST_MANIFEST"
}
