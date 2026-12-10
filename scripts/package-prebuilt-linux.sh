#!/usr/bin/env bash
# Packs the compiled hooks of one static Linux target into a release asset. Run by auto-release.yml
# on a Linux runner of the same CPU after `cargo build --release --locked --target <target>`.
#
# Usage: package-prebuilt-linux.sh <key> <out-dir> <target>
# Writes <out-dir>/ctx-guard-bin-<key>-linux-<arch>.tar.gz holding one binary per hook and
# SHA256SUMS. Fails if the key does not match the checked-out sources, the target is not for this
# CPU, or a binary fails its start-up check. idle-compact drives iTerm2, so it is never packed here.

set -euo pipefail

KEY=$1
OUT=$2
TARGET=$3
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
WORK=$(mktemp -d)
BIN_DIR="$WORK/bin"
CLONE_DIR="$ROOT"
info() { echo "INFO $*"; }
ok() { echo "OK $*"; }
warn() { echo "WARN $*" >&2; }
source "$ROOT/scripts/rust-binaries.sh"

check_key() {
    local actual
    actual=$("$ROOT/scripts/rust-key.sh" "$ROOT")
    [ "$actual" = "$KEY" ] || { warn "key $KEY does not match the sources ($actual)"; exit 1; }
}

check_target() {
    [ "${TARGET%%-*}" = "$(uname -m)" ] || { warn "$TARGET does not run on this $(uname -m) runner"; exit 1; }
}

check_static() {
    command -v file >/dev/null 2>&1 || return 0
    file "$1" | grep -Eq 'statically linked|static-pie linked' || { warn "$1 is not a static binary"; exit 1; }
}

place() {
    local binary="$1"
    cp "$ROOT/target/$TARGET/release/$binary" "$BIN_DIR/$binary"
    chmod 755 "$BIN_DIR/$binary"
    check_static "$BIN_DIR/$binary"
    rust_smoke_test "$binary" "$BIN_DIR/$binary" || { warn "$binary failed its start-up check"; exit 1; }
}

write_sums() {
    (cd "$BIN_DIR" && rust_sha_tool "${RUST_BINARIES[@]}" > SHA256SUMS)
}

pack() {
    mkdir -p "$OUT"
    tar -czf "$OUT/$(rust_asset_name "$KEY")" -C "$BIN_DIR" SHA256SUMS "${RUST_BINARIES[@]}"
}

check_key
check_target
mkdir -p "$BIN_DIR"
for binary in "${RUST_BINARIES[@]}"; do
    place "$binary"
done
write_sums
pack
ok "Packed ${RUST_BINARIES[*]} into $OUT/$(rust_asset_name "$KEY")"
