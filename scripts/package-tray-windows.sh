#!/usr/bin/env bash
# Packs the Windows tray app into one release asset. Run by auto-release.yml in Git Bash on a
# Windows runner after `cargo build --release --locked` in desktop/src-tauri.
#
# Usage: package-tray-windows.sh <exe> <out-dir>
# Writes <out-dir>/ctx-guard-tray-windows.zip holding one file, CtxGuard.exe. Fails if the file is
# missing, is not a Windows program, or is far smaller than a real build.

set -euo pipefail

EXE=$1
OUT=$2
ASSET="ctx-guard-tray-windows.zip"
INNER_NAME="CtxGuard.exe"
MIN_BYTES=1000000

fail() { echo "FAIL $*" >&2; exit 1; }

find_python() {
    local name
    for name in python3 python; do
        if command -v "$name" >/dev/null 2>&1 && "$name" -c '' >/dev/null 2>&1; then
            echo "$name"
            return 0
        fi
    done
    return 1
}

check_exe() {
    [ -f "$EXE" ] || fail "$EXE not found"
    [ "$(head -c 2 "$EXE")" = "MZ" ] || fail "$EXE is not a Windows program"
    [ "$(wc -c < "$EXE")" -ge "$MIN_BYTES" ] || fail "$EXE is smaller than $MIN_BYTES bytes"
}

pack() {
    local python
    python=$(find_python) || fail "no working python to write the zip"
    mkdir -p "$OUT"
    "$python" -I - "$EXE" "$OUT/$ASSET" "$INNER_NAME" <<'PY'
import sys
import zipfile

source, target, inner = sys.argv[1:4]
with zipfile.ZipFile(target, "w", zipfile.ZIP_DEFLATED) as archive:
    archive.write(source, inner)
PY
}

check_exe
pack
echo "OK Packed $EXE into $OUT/$ASSET"
