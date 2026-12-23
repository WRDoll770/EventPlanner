#!/usr/bin/env bash
# Macht aus den gebauten Paketen ein Update, das der Server anbietet:
#   scripts/sign-packages.sh STAND COMMIT ORDNER ZIEL
# STAND ist zum Beispiel 0.1.0+1766448000, siehe docs/APP-UPDATES.md. ORDNER enthält
# die Pakete, auch in Unterordnern. In ZIEL liegen danach die Pakete mit
# unterschriebener Beschreibung.
#
# Den privaten Schlüssel nennt TAURI_SIGNING_PRIVATE_KEY, sein Passwort
# TAURI_SIGNING_PRIVATE_KEY_PASSWORD. TAURI_CLI ist das Programm zum Unterschreiben.
set -euo pipefail

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

[ $# -eq 4 ] || fail "Aufruf: $0 STAND COMMIT ORDNER ZIEL"
release=$1 commit=${2:0:7} source=$3 target=$4
[[ $release =~ ^[0-9]+\.[0-9]+\.[0-9]+\+[0-9]+$ ]] || fail "„$release“ ist kein Stand"
[[ $2 =~ ^[0-9a-fA-F]{7,}$ ]] || fail "„$2“ ist kein Commit"
[ -n "${TAURI_SIGNING_PRIVATE_KEY:-}" ] || fail "TAURI_SIGNING_PRIVATE_KEY fehlt"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}
read -ra cli <<<"${TAURI_CLI:-npx --yes @tauri-apps/cli@2.13.1}"

mkdir -p "$target"
[ -z "$(find "$target" -name updates.json)" ] || fail "In $target liegt schon ein Update"
packages='{}'

# add MUSTER NAME SYSTEM… nimmt das eine Paket auf, auf das MUSTER passt.
add() {
    local pattern=$1 name=$2 found signature system
    shift 2
    found=$(find "$source" -type f -name "$pattern")
    [ -n "$found" ] || return 0
    [ "$(wc -l <<<"$found")" -eq 1 ] || fail "Mehrere Pakete passen auf $pattern: $found"
    cp "$found" "$target/$name"
    "${cli[@]}" signer sign --app-version "$release" "$target/$name" >/dev/null
    signature=$(cat "$target/$name.sig")
    rm "$target/$name.sig"
    for system in "$@"; do
        packages=$(jq --arg system "$system" --arg file "$name" --arg signature "$signature" \
            '.[$system] = {file: $file, signature: $signature}' <<<"$packages")
    done
}

# Die Systeme heißen so wie im Updater von Tauri.
add '*.AppImage' "event-planner_$commit.AppImage" linux-x86_64-appimage
add '*.deb' "event-planner_$commit.deb" linux-x86_64-deb
add '*.exe' "event-planner_$commit.exe" windows-x86_64-nsis
add '*.app.tar.gz' "event-planner_$commit.app.tar.gz" darwin-aarch64 darwin-x86_64
[ "$packages" != '{}' ] || fail "In $source liegt kein Paket"

# Zuletzt, denn erst damit gilt das Update als vollständig.
jq -n --arg release "$release" --arg commit "$commit" --argjson packages "$packages" \
    '{release: $release, commit: $commit, packages: $packages}' >"$target/updates.json"
echo "Update auf $release: $(jq -r '.packages | keys | join(", ")' "$target/updates.json")"
