#!/usr/bin/env bash
# Packs the compiled hooks of both macOS targets into one release asset. Run by auto-release.yml
# on a macOS runner after `cargo build --release --locked --target <t>` for both targets.
#
# Usage: package-prebuilt.sh <key> <out-dir>
# Writes <out-dir>/ctx-guard-bin-<key>-macos.tar.gz holding one universal binary per hook and
# SHA256SUMS. Fails if the key does not match the checked-out sources, or a slice fails its
# start-up check.

set -euo pipefail

KEY=$1
OUT=$2
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
TARGETS=(aarch64-apple-darwin x86_64-apple-darwin)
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

make_universal() {
    local binary="$1" slices=() target
    for target in "${TARGETS[@]}"; do
        slices+=("$ROOT/target/$target/release/$binary")
    done
    lipo -create "${slices[@]}" -output "$BIN_DIR/$binary"
}

sign() {
    codesign --force --sign - "$1"
    codesign --verify --strict "$1"
}

smoke_each_slice() {
    local binary="$1" arch thin
    for arch in arm64 x86_64; do
        thin="$WORK/$binary.$arch"
        lipo -thin "$arch" "$BIN_DIR/$binary" -output "$thin"
        rust_smoke_test "$binary" "$thin" || { warn "$binary ($arch) failed its start-up check"; exit 1; }
    done
}

write_sums() {
    (cd "$BIN_DIR" && shasum -a 256 "${RUST_BINARIES[@]}" > SHA256SUMS)
}

pack() {
    mkdir -p "$OUT"
    COPYFILE_DISABLE=1 tar --no-mac-metadata -czf "$OUT/$(rust_asset_name "$KEY")" -C "$BIN_DIR" SHA256SUMS "${RUST_BINARIES[@]}"
}

check_key
mkdir -p "$BIN_DIR"
for binary in "${RUST_BINARIES[@]}"; do
    make_universal "$binary"
    sign "$BIN_DIR/$binary"
    smoke_each_slice "$binary"
done
write_sums
pack
ok "Packed ${RUST_BINARIES[*]} into $OUT/$(rust_asset_name "$KEY")"
