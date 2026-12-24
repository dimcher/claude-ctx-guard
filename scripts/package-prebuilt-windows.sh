#!/usr/bin/env bash
# Packs the compiled hooks for Windows on x86_64 into a release asset. Run by auto-release.yml in
# Git Bash on a Windows runner after `cargo build --release --locked --target x86_64-pc-windows-msvc`.
#
# Usage: package-prebuilt-windows.sh <key> <out-dir>
# Writes <out-dir>/ctx-guard-bin-<key>-windows-x86_64.tar.gz holding one .exe per hook and
# SHA256SUMS. Fails if the key does not match the checked-out sources, this is not Git Bash on
# x86_64, or a binary fails its start-up check. idle-compact drives iTerm2, so it is never packed here.

set -euo pipefail

KEY=$1
OUT=$2
TARGET=x86_64-pc-windows-msvc
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d)
BIN_DIR="$WORK/bin"
export CLONE_DIR="$ROOT"
info() { echo "INFO $*"; }
ok() { echo "OK $*"; }
warn() { echo "WARN $*" >&2; }
source "$ROOT/scripts/rust-binaries.sh"

check_key() {
    local actual
    actual=$("$ROOT/scripts/rust-key.sh" "$ROOT")
    [ "$actual" = "$KEY" ] || { warn "key $KEY does not match the sources ($actual)"; exit 1; }
}

check_platform() {
    [ "$(rust_platform)" = windows-x86_64 ] || { warn "run this in Git Bash on Windows x86_64"; exit 1; }
}

place() {
    local binary="$1" file
    file=$(rust_file "$binary")
    cp "$ROOT/target/$TARGET/release/$file" "$BIN_DIR/$file"
    rust_smoke_test "$binary" "$BIN_DIR/$file" || { warn "$binary failed its start-up check"; exit 1; }
}

write_sums() {
    local file
    for file in $(rust_file_names); do
        printf '%s  %s\n' "$(rust_file_sha "$BIN_DIR/$file")" "$file"
    done > "$BIN_DIR/SHA256SUMS"
}

pack() {
    local names=()
    mapfile -t names < <(rust_file_names)
    mkdir -p "$OUT"
    tar -czf "$OUT/$(rust_asset_name "$KEY")" -C "$BIN_DIR" SHA256SUMS "${names[@]}"
}

check_key
check_platform
mkdir -p "$BIN_DIR"
for binary in "${RUST_BINARIES[@]}"; do
    place "$binary"
done
write_sums
pack
ok "Packed ${RUST_BINARIES[*]} into $OUT/$(rust_asset_name "$KEY")"
