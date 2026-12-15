#!/usr/bin/env bash
# Shell twin of scripts/prebuilt.py, sourced by scripts/rust-binaries.sh on a system without Python.
#
# prebuilt_find <releases.json> <repo> <asset-name>
#     Prints the download URL of the asset, or returns 1 when no release has it.
# prebuilt_extract <archive> <dest> <binary>...
#     Unpacks only regular files named after a binary, checks each against the archive's
#     SHA256SUMS, and prints the names that passed. Returns 1 on a link, a path, an unknown
#     entry, a missing sum or a sum that does not match.

PREBUILT_SUMS="SHA256SUMS"

prebuilt_json_tokens() {
    grep -oE '"([^"\\]|\\.)*"|[][{},:]|-?[0-9][0-9.eE+-]*|true|false|null' "$1" || true
}

prebuilt_pick_url() {
    awk -v asset="\"$1\"" -v prefix="$2" '
        function opened(token) {
            depth++
            kind[depth] = token
            wants_key[depth] = (token == "{")
            if (token == "{" && depth == 2) { skip = 0; match_url = "" }
            if (token == "{" && depth == 4 && key[2] == "\"assets\"") { name = ""; url = "" }
        }
        function closed(token) {
            if (token == "}" && depth == 4 && key[2] == "\"assets\"" && name == asset \
                && index(url, prefix) == 1 && match_url == "") match_url = url
            if (token == "}" && depth == 2 && !skip && match_url != "" && found == "") found = match_url
            depth--
        }
        function scalar(token) {
            if (depth == 2 && (key[2] == "\"draft\"" || key[2] == "\"prerelease\"") && token == "true") skip = 1
            if (depth == 4 && key[2] == "\"assets\"" && key[4] == "\"name\"") name = token
            if (depth == 4 && key[2] == "\"assets\"" && key[4] == "\"browser_download_url\"") {
                url = substr(token, 2, length(token) - 2)
            }
        }
        $0 == "{" || $0 == "[" { opened($0); next }
        $0 == "}" || $0 == "]" { closed($0); next }
        $0 == ":" { next }
        $0 == "," { if (kind[depth] == "{") wants_key[depth] = 1; next }
        kind[depth] == "{" && wants_key[depth] { key[depth] = $0; wants_key[depth] = 0; next }
        { scalar($0) }
        END { if (found == "") exit 1; print found }
    '
}

prebuilt_find() {
    local listing="$1" repo="$2" asset="$3"
    prebuilt_json_tokens "$listing" | prebuilt_pick_url "$asset" "https://github.com/$repo/releases/download/"
}

prebuilt_sha() {
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        sha256sum "$1" | cut -d' ' -f1
    fi
}

prebuilt_allowed() {
    local name="$1" allowed
    shift
    for allowed in "$@"; do
        [ "$name" != "$allowed" ] || return 0
    done
    return 1
}

prebuilt_only_regular_files() {
    local listing
    listing=$(tar -tvzf "$1" 2>/dev/null) || return 1
    [ -n "$listing" ] && ! printf '%s\n' "$listing" | grep -qv '^-'
}

prebuilt_names_allowed() {
    local archive="$1" names name
    shift
    names=$(tar -tzf "$archive" 2>/dev/null) || return 1
    [ -z "$(printf '%s\n' "$names" | sort | uniq -d)" ] || return 1
    printf '%s\n' "$names" | grep -qxF "$PREBUILT_SUMS" || return 1
    while IFS= read -r name; do
        prebuilt_allowed "$name" "$PREBUILT_SUMS" "$@" || return 1
    done <<< "$names"
}

prebuilt_recorded_sum() {
    awk -v name="$2" '
        {
            line = $0
            sub(/^[ \t\r\v\f]+/, "", line)
            sub(/[ \t\r\v\f]+$/, "", line)
            split_at = index(line, "  ")
            if (split_at && substr(line, split_at + 2) == name) digest = substr(line, 1, split_at - 1)
        }
        END { print digest }
    ' "$1"
}

prebuilt_payloads() {
    local staging="$1" name
    for name in "$staging"/*; do
        [ "${name##*/}" = "$PREBUILT_SUMS" ] || printf '%s\n' "${name##*/}"
    done | sort
}

prebuilt_sums_match() {
    local staging="$1" name recorded
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        recorded=$(prebuilt_recorded_sum "$staging/$PREBUILT_SUMS" "$name")
        [ -n "$recorded" ] && [ "$recorded" = "$(prebuilt_sha "$staging/$name")" ] || return 1
    done < <(prebuilt_payloads "$staging")
}

prebuilt_unpack_checked() {
    local archive="$1" staging="$2"
    shift 2
    prebuilt_only_regular_files "$archive" && prebuilt_names_allowed "$archive" "$@" \
        && tar -xzf "$archive" -C "$staging" 2>/dev/null && prebuilt_sums_match "$staging"
}

prebuilt_write_payloads() {
    local staging="$1" dest="$2" name
    mkdir -p "$dest"
    while IFS= read -r name; do
        [ -n "$name" ] || continue
        cp "$staging/$name" "$dest/$name" && chmod 755 "$dest/$name" || return 1
    done < <(prebuilt_payloads "$staging")
}

prebuilt_extract() {
    local archive="$1" dest="$2" staging status=1
    shift 2
    staging=$(mktemp -d)
    if prebuilt_unpack_checked "$archive" "$staging" "$@"; then
        prebuilt_write_payloads "$staging" "$dest" && prebuilt_payloads "$staging" | paste -sd ' ' - && status=0
    else
        echo "rejected: the archive is not what was expected" >&2
    fi
    rm -rf "$staging"
    return $status
}
