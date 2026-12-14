#!/usr/bin/env bash
# Packs the universal CtxGuard.app into one release asset. Run by auto-release.yml on a macOS
# runner after `cargo tauri build --target universal-apple-darwin --bundles app`.
#
# Usage: package-tray.sh <app> <out-dir>
# Writes <out-dir>/ctx-guard-tray-macos.zip. Fails if the app is not universal, does not carry
# the expected bundle id, or fails its signature check.

set -euo pipefail

APP=$1
OUT=$2
ASSET="ctx-guard-tray-macos.zip"
BUNDLE_ID="com.dimcher.ctx-guard"
BINARY="$APP/Contents/MacOS/ctx-guard-desktop"

fail() { echo "FAIL $*" >&2; exit 1; }

check_bundle_id() {
    local id
    id=$(/usr/libexec/PlistBuddy -c "Print :CFBundleIdentifier" "$APP/Contents/Info.plist")
    [ "$id" = "$BUNDLE_ID" ] || fail "bundle id is $id, expected $BUNDLE_ID"
}

check_universal() {
    local archs
    archs=$(lipo -archs "$BINARY")
    case " $archs " in *" arm64 "*) ;; *) fail "no arm64 slice in $BINARY ($archs)" ;; esac
    case " $archs " in *" x86_64 "*) ;; *) fail "no x86_64 slice in $BINARY ($archs)" ;; esac
}

sign() {
    codesign --force --deep --sign - "$APP"
    codesign --verify --deep --strict "$APP"
}

pack() {
    mkdir -p "$OUT"
    ditto -c -k --keepParent "$APP" "$OUT/$ASSET"
}

[ -x "$BINARY" ] || fail "$BINARY not found"
check_bundle_id
check_universal
sign
pack
echo "OK Packed $APP into $OUT/$ASSET"
