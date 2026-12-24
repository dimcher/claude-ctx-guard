#!/usr/bin/env bash
# Writes the installed release name to ~/.claude/scripts/VERSION, the first place /ctx-status looks.
# Sourced by install.sh and update.sh from the release clone. The file counts as ours only while
# its checksum matches the one recorded when it was written, so a file someone else put there is
# never replaced or removed. Needs info, ok and warn from the caller.

VERSION_FILE="$HOME/.claude/scripts/VERSION"
VERSION_MANIFEST="$HOME/.claude/context-guard/installed-version.sha256"

version_sha() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        sha256sum "$1" | cut -d' ' -f1
    fi
}

release_name() {
    if [ -s "$1/VERSION" ]; then
        head -n 1 "$1/VERSION"
    else
        # Only a version tag counts: a bare commit hash from an untagged clone
        # would make the tray's update check unable to compare versions.
        local described
        described=$(git -C "$1" describe --tags --always 2>/dev/null) || return 1
        case "$described" in
            v[0-9]*.[0-9]*.[0-9]*|*[0-9]*.[0-9]*.[0-9]*) printf '%s\n' "$described" ;;
            *) return 1 ;;
        esac
    fi
}

version_file_is_ours() {
    [ -f "$VERSION_FILE" ] && [ ! -L "$VERSION_FILE" ] && [ -f "$VERSION_MANIFEST" ] \
        && [ "$(version_sha "$VERSION_FILE")" = "$(cat "$VERSION_MANIFEST")" ]
}

version_file_is_free() {
    [ ! -e "$VERSION_FILE" ] && [ ! -L "$VERSION_FILE" ]
}

record_version_file() {
    mkdir -p "$(dirname "$VERSION_MANIFEST")"
    version_sha "$VERSION_FILE" > "$VERSION_MANIFEST"
}

write_version_file() {
    local clone="$1" name
    name=$(release_name "$clone") || return 0
    [ -n "$name" ] || return 0
    if ! version_file_is_free && ! version_file_is_ours; then
        warn "$VERSION_FILE is not ours; left as is, so /ctx-status may show another version"
        return 0
    fi
    mkdir -p "$(dirname "$VERSION_FILE")"
    printf '%s\n' "$name" > "$VERSION_FILE" || return 0
    record_version_file
}

remove_version_file() {
    if version_file_is_ours; then
        rm -f "$VERSION_FILE"
        ok "Removed $VERSION_FILE"
    elif ! version_file_is_free; then
        warn "$VERSION_FILE is not what we installed; left as is"
    fi
    rm -f "$VERSION_MANIFEST"
}
