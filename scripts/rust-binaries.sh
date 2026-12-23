# Compiled hook install helpers, sourced by install.sh and update.sh.
# The caller sets BIN_DIR and CLONE_DIR and defines info, ok and warn.
# A file is only replaced or removed when its checksum is on our list; anything else
# with one of our names is moved to $BIN_DIR/.stale, never deleted.
#
# Each hook comes from the release asset built for the same sources (matched by content
# key), else from cargo, else the Python hook runs. CTX_GUARD_BUILD=prebuilt|source|off
# limits this to one source, or to none. Prebuilt hooks exist for macOS, for Linux on x86_64
# and arm64, and for Windows on x86_64 (Git Bash), where each binary ends in .exe. idle-compact
# drives iTerm2 and is not built for Windows. An empty RUST_PYTHON means no Python: the release
# listing and archive are then read by scripts/prebuilt.sh.

RUST_HELPERS_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUST_NOT_ON_WINDOWS=(idle-compact)

rust_on_windows() {
    case "$(uname -s)" in
        MINGW*|MSYS*|CYGWIN*) return 0 ;;
        *) return 1 ;;
    esac
}

rust_platform() {
    case "$(uname -s) $(uname -m)" in
        Darwin\ *) echo macos ;;
        "Linux x86_64") echo linux-x86_64 ;;
        "Linux aarch64"|"Linux arm64") echo linux-aarch64 ;;
        MINGW*\ x86_64|MSYS*\ x86_64|CYGWIN*\ x86_64) echo windows-x86_64 ;;
        *) echo "" ;;
    esac
}

rust_runs_here() {
    local binary="$1" skipped
    rust_on_windows || return 0
    for skipped in "${RUST_NOT_ON_WINDOWS[@]}"; do
        [ "$binary" != "$skipped" ] || return 1
    done
}

RUST_EXE=""
! rust_on_windows || RUST_EXE=".exe"

rust_file() {
    echo "$1$RUST_EXE"
}

RUST_BINARIES=()
while read -r rust_listed; do
    [ -z "$rust_listed" ] || ! rust_runs_here "$rust_listed" || RUST_BINARIES+=("$rust_listed")
done < "$RUST_HELPERS_DIR/rust-binaries.list"
unset rust_listed
RUST_STATE_DIR="${RUST_STATE_DIR:-$HOME/.claude/context-guard}"
RUST_MANIFEST="$RUST_STATE_DIR/rust-binaries.sha256"
RUST_KEY_FILE="$RUST_STATE_DIR/rust-binaries.key"
RUST_RELEASE_FILE="$RUST_STATE_DIR/rust-binaries.release"
RUST_STALE_DIR="$BIN_DIR/.stale"
RUST_REPO="dimcher/claude-ctx-guard"
RUST_RELEASES_API="https://api.github.com/repos/$RUST_REPO/releases?per_page=20"
RUST_SIGNER_WORKFLOW="$RUST_REPO/.github/workflows/auto-release.yml"
RUST_PYTHON="${RUST_PYTHON-python3}"
! declare -F is_macos_python_stub >/dev/null || ! is_macos_python_stub "$RUST_PYTHON" || RUST_PYTHON=""
source "$RUST_HELPERS_DIR/prebuilt.sh"

rust_sha_tool() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$@"
    else
        sha256sum "$@"
    fi
}

rust_file_sha() {
    rust_sha_tool "$1" | cut -d' ' -f1
}

rust_recorded_sha() {
    [ -f "$RUST_MANIFEST" ] && awk -v name="$1" '$2 == name {print $1}' "$RUST_MANIFEST"
}

rust_is_ours() {
    local path="$BIN_DIR/$1$RUST_EXE" recorded
    recorded=$(rust_recorded_sha "$1" || true)
    [ -f "$path" ] && [ -n "$recorded" ] && grep -qxF -- "$(rust_file_sha "$path")" <<< "$recorded"
}

# Written before the binary is moved into place, so an install stopped halfway still leaves every
# placed binary on record and uninstall can remove it.
rust_record_early() {
    printf '%s  %s\n' "$(rust_file_sha "$2")" "$1" >> "$RUST_MANIFEST"
}

rust_present() {
    [ -e "$BIN_DIR/$1$RUST_EXE" ] || [ -L "$BIN_DIR/$1$RUST_EXE" ]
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
    mv "$BIN_DIR/$binary$RUST_EXE" "$target"
    warn "$BIN_DIR/$binary$RUST_EXE $reason; moved it to $target"
}

rust_set_aside_unplaced() {
    rust_present "$1" || return 0
    if rust_is_ours "$1"; then
        rust_move_aside "$1" "could not be refreshed, so the Python hook runs instead"
    else
        rust_move_aside "$1" "was not installed by us and would shadow the Python hook"
    fi
}

rust_required_version() {
    sed -n 's/^rust-version = "\(.*\)"$/\1/p' "$CLONE_DIR/Cargo.toml" 2>/dev/null | head -n 1
}

rust_cargo_version() {
    cargo --version 2>/dev/null | awk '{print $2}'
}

rust_version_older() {
    awk -v have="$1" -v need="$2" 'BEGIN {
        split(have, h, "."); split(need, n, ".")
        for (i = 1; i <= 3; i++) {
            if (h[i] + 0 < n[i] + 0) exit 0
            if (h[i] + 0 > n[i] + 0) exit 1
        }
        exit 1
    }'
}

rust_cargo_too_old() {
    local need have
    command -v cargo >/dev/null 2>&1 || return 1
    need=$(rust_required_version)
    have=$(rust_cargo_version)
    [ -n "$need" ] && [ -n "$have" ] && rust_version_older "$have" "$need"
}

rust_old_cargo_note() {
    echo "cargo $(rust_cargo_version) is older than Rust $(rust_required_version), which the compiled hooks need, so they are not built. Run rustup update to build them"
}

rust_cargo_available() {
    command -v cargo >/dev/null 2>&1 && ! rust_cargo_too_old
}

rust_build_binary() {
    (cd "$CLONE_DIR" && CARGO_TARGET_DIR="$CLONE_DIR/target" cargo build --release --locked --quiet -p "$1")
}

rust_clear_quarantine() {
    command -v xattr >/dev/null 2>&1 && xattr -d com.apple.quarantine "$1" 2>/dev/null
    return 0
}

rust_idle_compact_skipped() {
    local state="$1/.claude/context-guard"
    grep -q '"result": "skipped"' "$state/log.jsonl" 2>/dev/null && [ ! -e "$state/idle-compact.json" ]
}

rust_time_limit_prefix() {
    local perl_bin timeout_bin
    if perl_bin=$(command -v perl); then
        printf '%s\n' "$perl_bin" -e 'alarm 10; exec {$ARGV[0]} @ARGV or exit 127'
    elif timeout_bin=$(command -v timeout); then
        printf '%s\n' "$timeout_bin" 10
    fi
}

# The check runs with an empty environment so the user's own switches (IDLE_COMPACT=off and the like)
# cannot make a good binary look broken. The time limiter is looked up on the caller's PATH and run by
# its full path, because the clean PATH may not hold it (NixOS, slim containers). With neither perl nor
# timeout the binary runs without a limit: its input is closed, so it ends on its own, and failing here
# would throw away every good binary on such a system.
rust_run_clean() {
    local home="$1" limit=() windows=()
    shift
    while IFS= read -r part; do limit+=("$part"); done < <(rust_time_limit_prefix)
    while IFS= read -r part; do windows+=("$part"); done < <(rust_windows_env "$home")
    env -i HOME="$home" PATH="/usr/bin:/bin" ${windows[@]+"${windows[@]}"} ${limit[@]+"${limit[@]}"} "$@"
}

rust_windows_env() {
    rust_on_windows || return 0
    echo "USERPROFILE=$(cygpath -w "$1" 2>/dev/null || echo "$1")"
    echo "SYSTEMROOT=${SYSTEMROOT:-C:\\Windows}"
}

rust_smoke_test() {
    local binary="$1" path="$2" scratch status=0
    scratch=$(mktemp -d)
    case "$binary" in
        context-guard-filter)
            printf 'ok\n' | rust_run_clean "$scratch" "$path" "$scratch/spill" "$scratch/done" >/dev/null 2>&1 || status=$? ;;
        idle-compact)
            printf '{"notification_type":"idle_prompt"}' | rust_run_clean "$scratch" "$path" >/dev/null 2>&1 || status=$?
            [ $status -ne 0 ] || rust_idle_compact_skipped "$scratch" || status=1 ;;
        ctx-guard-cli)
            rust_run_clean "$scratch" "$path" help </dev/null >/dev/null 2>&1 || status=$? ;;
        *)
            printf '{}' | rust_run_clean "$scratch" "$path" >/dev/null 2>&1 || status=$? ;;
    esac
    rm -r "$scratch"
    return $status
}

rust_stage_binary() {
    local binary="$1" source_dir="$2" staged
    [ -f "$source_dir/$binary$RUST_EXE" ] || return 1
    staged=$(mktemp "$BIN_DIR/.$binary.XXXXXX$RUST_EXE") || return 1
    if cp "$source_dir/$binary$RUST_EXE" "$staged" && chmod 755 "$staged" \
        && rust_clear_quarantine "$staged" && rust_smoke_test "$binary" "$staged"; then
        echo "$staged"
        return 0
    fi
    rm -f "$staged"
    return 1
}

rust_place_binary() {
    local binary="$1" source_dir="$2" staged
    staged=$(rust_stage_binary "$binary" "$source_dir") || return 1
    if rust_present "$binary" && ! rust_is_ours "$binary"; then
        rust_move_aside "$binary" "was not installed by us"
    fi
    rust_record_early "$binary" "$staged"
    mv -f "$staged" "$BIN_DIR/$binary$RUST_EXE"
}

rust_build_and_place() {
    local binary="$1"
    rust_cargo_available || return 1

    # Use spinner if available (sourced from install.sh), else plain info.
    # Always call rust_build_binary() (not cargo directly) so tests can stub it.
    if declare -f with_spinner >/dev/null 2>&1; then
        with_spinner "Building and verifying $binary..." rust_build_binary "$binary" \
            || { warn "$binary did not build"; return 1; }
    else
        info "Building $binary with cargo..."
        rust_build_binary "$binary" || { warn "$binary did not build"; return 1; }
    fi
    rust_place_binary "$binary" "$CLONE_DIR/target/release" \
        || { warn "$binary failed its start-up check, so it was not installed"; return 1; }
}

rust_place_prebuilt() {
    local binary="$1" prebuilt_dir="$2"
    [ -n "$prebuilt_dir" ] && [ -f "$prebuilt_dir/$binary$RUST_EXE" ] || return 1
    rust_place_binary "$binary" "$prebuilt_dir" \
        || { warn "prebuilt $binary failed its start-up check"; return 1; }
}

rust_build_mode() {
    case "${CTX_GUARD_BUILD:-auto}" in
        auto|prebuilt|source|off) echo "${CTX_GUARD_BUILD:-auto}" ;;
        *) echo invalid ;;
    esac
}

rust_content_key() {
    "$RUST_HELPERS_DIR/rust-key.sh" "$CLONE_DIR" 2>/dev/null
}

rust_asset_name() {
    echo "ctx-guard-bin-$1-${2:-$(rust_platform)}.tar.gz"
}

rust_prebuilt_supported() {
    [ -n "$(rust_platform)" ]
}

rust_download() {
    curl -fsSL --proto =https --max-time "$3" -o "$2" "$1"
}

rust_prebuilt_tool() {
    local action="$1"
    shift
    if [ -n "$RUST_PYTHON" ]; then
        "$RUST_PYTHON" -I "$RUST_HELPERS_DIR/prebuilt.py" "$action" "$@"
    else
        "prebuilt_$action" "$@"
    fi
}

rust_asset_url() {
    local key="$1" listing="$2"
    rust_download "$RUST_RELEASES_API" "$listing" 30 || { info "Could not list releases" >&2; return 1; }
    rust_prebuilt_tool find "$listing" "$RUST_REPO" "$(rust_asset_name "$key")" \
        || { info "No release has prebuilt hooks for these sources" >&2; return 1; }
}

rust_gh_signed_in() {
    command -v gh >/dev/null 2>&1 && gh auth status >/dev/null 2>&1
}

rust_allow_unverified() {
    [ "${CTX_GUARD_ALLOW_UNVERIFIED:-}" = 1 ]
}

rust_attestation_verified() {
    gh attestation verify "$1" --repo "$RUST_REPO" --signer-workflow "$RUST_SIGNER_WORKFLOW" \
        --source-ref refs/heads/master --deny-self-hosted-runners >/dev/null 2>&1 \
        || { warn "The downloaded release binary $1 failed the build provenance check"; return 1; }
}

rust_provenance_ok() {
    rust_gh_signed_in && { rust_attestation_verified "$1"; return; }
    if rust_allow_unverified; then
        info "gh is not signed in; installing unverified prebuilt hooks because CTX_GUARD_ALLOW_UNVERIFIED=1"
        return 0
    fi
    warn "Prebuilt hooks skipped: their build provenance cannot be checked because gh is not signed in. Run gh auth login, or set CTX_GUARD_ALLOW_UNVERIFIED=1 to accept them unverified"
    return 1
}

rust_file_names() {
    local binary
    for binary in "${RUST_BINARIES[@]}"; do
        rust_file "$binary"
    done
}

rust_unpack_prebuilt() {
    local names=() name
    while IFS= read -r name; do names+=("$name"); done < <(rust_file_names)
    rust_prebuilt_tool extract "$1" "$2" "${names[@]}" >/dev/null \
        || { warn "The prebuilt hooks archive was rejected"; return 1; }
}

rust_fetch_prebuilt() {
    local key="$1" work="$2" url
    [ -n "$key" ] || return 1
    url=$(rust_asset_url "$key" "$work/releases.json") || return 1
    rust_download "$url" "$work/hooks.tar.gz" 120 || { warn "Could not download $url"; return 1; }
    if ! rust_provenance_ok "$work/hooks.tar.gz"; then
        # gh signed in and the check itself failed: the release is suspect (a bad
        # release or a tampered download), not merely uncheckable. Building from
        # source would hide that, so it takes an explicit opt-in.
        if rust_gh_signed_in && [ -z "${CTX_GUARD_ALLOW_SOURCE_FALLBACK:-}" ]; then
            warn "The release was rejected, not skipped — do not install its binaries from elsewhere"
            warn "Not building from source; set CTX_GUARD_ALLOW_SOURCE_FALLBACK=1 to do so anyway"
            RUST_PROVENANCE_REJECTED=1
            export RUST_PROVENANCE_REJECTED
        elif rust_gh_signed_in; then
            info "CTX_GUARD_ALLOW_SOURCE_FALLBACK=1 is set: building the hooks from source instead"
        fi
        return 1
    fi
    rust_unpack_prebuilt "$work/hooks.tar.gz" "$work/bin"
}

rust_wants_prebuilt() {
    case "$1" in auto|prebuilt) rust_prebuilt_supported ;; *) return 1 ;; esac
}

rust_install_one() {
    local binary="$1" mode="$2" prebuilt_dir="$3"
    case "$mode" in
        auto)
            rust_place_prebuilt "$binary" "$prebuilt_dir" && return 0
            [ -n "${RUST_PROVENANCE_REJECTED:-}" ] && return 1
            rust_build_and_place "$binary"
            ;;
        prebuilt) rust_place_prebuilt "$binary" "$prebuilt_dir" ;;
        source) rust_build_and_place "$binary" ;;
        *) return 1 ;;
    esac
}

rust_recorded_key() {
    [ -f "$RUST_KEY_FILE" ] && cat "$RUST_KEY_FILE"
}

# An installed binary built from these same sources stays when nothing new could be placed
# and cargo is missing: moving it aside would only swap a good binary for the slower Python.
rust_keeps_current() {
    local binary="$1" mode="$2" key="$3"
    [ "$mode" != off ] && [ -n "$key" ] && ! rust_cargo_available \
        && [ "$(rust_recorded_key || true)" = "$key" ] && rust_is_ours "$binary"
}

rust_write_key() {
    local key="$1" staged
    staged=$(mktemp "$RUST_STATE_DIR/.rust-binaries-key.XXXXXX")
    echo "$key" > "$staged"
    mv -f "$staged" "$RUST_KEY_FILE"
}

rust_release_name() {
    if [ -s "$CLONE_DIR/VERSION" ]; then
        head -n 1 "$CLONE_DIR/VERSION"
    else
        git -C "$CLONE_DIR" describe --tags --always 2>/dev/null
    fi
}

# Records the release the installed binaries belong to: they were built from this clone's
# sources when the recorded key matches its key. bin/ctx-guard and claude-ctx-guard-config hand
# over to the binaries only while this matches their own VERSION, so a newer Homebrew copy never
# runs binaries left by an older manual install.
rust_write_release() {
    local key name staged
    key=$(rust_content_key || true)
    name=$(rust_release_name || true)
    rm -f "$RUST_RELEASE_FILE"
    [ -n "$key" ] && [ -n "$name" ] && [ "$(rust_recorded_key || true)" = "$key" ] || return 0
    staged=$(mktemp "$RUST_STATE_DIR/.rust-binaries-release.XXXXXX") || return 0
    printf '%s\n' "$name" > "$staged" && mv -f "$staged" "$RUST_RELEASE_FILE"
}

rust_resolved_mode() {
    local mode
    mode=$(rust_build_mode)
    if [ "$mode" = invalid ]; then
        warn "CTX_GUARD_BUILD=$CTX_GUARD_BUILD is not prebuilt, source or off; trying both" >&2
        mode=auto
    fi
    echo "$mode"
}

rust_refresh_binaries() {
    local binary manifest mode key work prebuilt_dir="" placed=() kept=()
    mkdir -p "$BIN_DIR" "$RUST_STATE_DIR"
    mode=$(rust_resolved_mode)
    key=$(rust_content_key || true)
    work=$(mktemp -d)
    if rust_wants_prebuilt "$mode" && rust_fetch_prebuilt "$key" "$work"; then
        prebuilt_dir="$work/bin"
    fi
    manifest=$(mktemp "$RUST_STATE_DIR/.rust-binaries.XXXXXX")
    for binary in "${RUST_BINARIES[@]}"; do
        if rust_install_one "$binary" "$mode" "$prebuilt_dir"; then
            echo "$(rust_file_sha "$BIN_DIR/$binary$RUST_EXE")  $binary" >> "$manifest"
            placed+=("$binary")
        elif rust_keeps_current "$binary" "$mode" "$key"; then
            echo "$(rust_file_sha "$BIN_DIR/$binary$RUST_EXE")  $binary" >> "$manifest"
            kept+=("$binary")
        else
            rust_set_aside_unplaced "$binary"
        fi
    done
    rm -r "$work"
    mv -f "$manifest" "$RUST_MANIFEST"
    [ -z "$key" ] || rust_write_key "$key"
    rust_write_release
    [ ${#placed[@]} -eq 0 ] || ok "Compiled hooks installed to $BIN_DIR: ${placed[*]}"
    [ ${#kept[@]} -eq 0 ] || ok "Compiled hooks already up to date: ${kept[*]}"
}

rust_safe_name() {
    case "$1" in
        ""|*[!a-z-]*) return 1 ;;
    esac
}

rust_remove_ours() {
    local name
    [ -f "$RUST_MANIFEST" ] || return 0
    while read -r _ name; do
        rust_safe_name "$name" && rust_present "$name" || continue
        if rust_is_ours "$name"; then
            rm "$BIN_DIR/$name$RUST_EXE"
            ok "Removed compiled $name"
        else
            warn "$BIN_DIR/$name$RUST_EXE does not match what we installed; left as is"
        fi
    done < "$RUST_MANIFEST"
    rm -f "$RUST_MANIFEST" "$RUST_KEY_FILE" "$RUST_RELEASE_FILE"
}
