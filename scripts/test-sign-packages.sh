#!/usr/bin/env bash
# Prüft scripts/sign-packages.sh und scripts/check-signatures.sh mit einem Schlüssel nur
# für diesen Test. Dass die App die Unterschriften annimmt, prüft
# scripts/test-app-update.sh.
set -euo pipefail
cd "$(dirname "$0")"

folder=$(mktemp -d)
trap 'rm -r "$folder"' EXIT

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

npx --yes @tauri-apps/cli@2.13.1 signer generate --ci -p "" -w "$folder/test.key" >/dev/null
TAURI_SIGNING_PRIVATE_KEY=$(cat "$folder/test.key")
export TAURI_SIGNING_PRIVATE_KEY

mkdir -p "$folder/built/linux/deb" "$folder/built/linux/appimage" "$folder/built/mac"
echo deb >"$folder/built/linux/deb/Event Planner_0.1.0_amd64_1a2b3c4.deb"
echo appimage >"$folder/built/linux/appimage/Event Planner_0.1.0_amd64_1a2b3c4.AppImage"
echo mac >"$folder/built/mac/Event Planner_universal_1a2b3c4.app.tar.gz"
# Zum Installieren von Hand, die App aktualisiert sich nicht damit.
echo dmg >"$folder/built/mac/Event Planner_0.1.0_universal_1a2b3c4.dmg"
commit=1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d
./sign-packages.sh 0.1.0+5 $commit "$folder/built" "$folder/update"

files=$(cd "$folder/update" && find . -type f | LC_ALL=C sort)
expected="./event-planner_1a2b3c4.AppImage
./event-planner_1a2b3c4.app.tar.gz
./event-planner_1a2b3c4.deb
./updates.json"
[ "$files" = "$expected" ] || fail "Falsche Dateien: $files"
described=$(jq -r '"\(.release) \(.commit)", (.packages | to_entries[] | "\(.key) \(.value.file)")' \
    "$folder/update/updates.json")
expected="0.1.0+5 1a2b3c4
darwin-aarch64 event-planner_1a2b3c4.app.tar.gz
darwin-x86_64 event-planner_1a2b3c4.app.tar.gz
linux-x86_64-appimage event-planner_1a2b3c4.AppImage
linux-x86_64-deb event-planner_1a2b3c4.deb"
[ "$(LC_ALL=C sort <<<"$described")" = "$expected" ] || fail "Falsche Beschreibung: $described"
jq -r '.packages[].signature' "$folder/update/updates.json" | while read -r signature; do
    base64 -d <<<"$signature" | grep -q 'version:0.1.0+5$' || fail "Der Stand ist nicht unterschrieben"
done

EP_UPDATE_KEY=$(cat "$folder/test.key.pub") ./check-signatures.sh "$folder/update"
rejects() {
    local key=$1 update=$2
    if EP_UPDATE_KEY=$key ./check-signatures.sh "$update" >/dev/null 2>&1; then fail "Angenommen: $3"; fi
}
npx --yes @tauri-apps/cli@2.13.1 signer generate --ci -p "" -w "$folder/other.key" >/dev/null
rejects "$(cat "$folder/other.key.pub")" "$folder/update" "ein anderer Schlüssel"
rejects "" "$folder/update" "kein Schlüssel"
rejects "kein Schlüssel" "$folder/update" "etwas, das kein Schlüssel ist"
cp -r "$folder/update" "$folder/changed"
echo mehr >>"$folder/changed/event-planner_1a2b3c4.deb"
rejects "$(cat "$folder/test.key.pub")" "$folder/changed" "ein verändertes Paket"
cp "$folder/update/event-planner_1a2b3c4.deb" "$folder/changed/"
jq '.release = "0.1.0+6"' "$folder/update/updates.json" >"$folder/changed/updates.json"
rejects "$(cat "$folder/test.key.pub")" "$folder/changed" "ein anderer Stand"

refuses() {
    if ./sign-packages.sh "$@" >/dev/null 2>&1; then fail "Kein Fehler bei: $*"; fi
}
mkdir "$folder/empty"
refuses 0.1.0+5 $commit "$folder/empty" "$folder/a"
refuses 0.1.0 $commit "$folder/built" "$folder/b"
refuses 0.1.0+5 main "$folder/built" "$folder/c"
refuses 0.1.0+5 $commit "$folder/built" "$folder/update"
cp "$folder/built/linux/deb/"*.deb "$folder/built/zweites.deb"
refuses 0.1.0+5 $commit "$folder/built" "$folder/d"
rm "$folder/built/zweites.deb"
TAURI_SIGNING_PRIVATE_KEY='' refuses 0.1.0+5 $commit "$folder/built" "$folder/e"
echo "Die Pakete sind richtig unterschrieben und beschrieben"
