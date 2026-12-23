#!/usr/bin/env bash
# Prüft, ob die Unterschriften eines Updates zum öffentlichen Schlüssel der Apps passen:
#   scripts/check-signatures.sh ORDNER
# ORDNER enthält updates.json und die Pakete aus scripts/sign-packages.sh. Den
# Schlüssel nennt EP_UPDATE_KEY, wie beim Übersetzen der App. Braucht jq und minisign.
set -euo pipefail

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

[ $# -eq 1 ] || fail "Aufruf: $0 ORDNER"
folder=$1
[ -n "${EP_UPDATE_KEY:-}" ] || fail "EP_UPDATE_KEY fehlt"
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT
base64 -d <<<"$EP_UPDATE_KEY" >"$work/key.pub" 2>/dev/null || fail "EP_UPDATE_KEY ist kein Schlüssel"

release=$(jq -er .release "$folder/updates.json")
jq -er '.packages | to_entries[] | "\(.key)\t\(.value.file)\t\(.value.signature)"' \
    "$folder/updates.json" >"$work/packages" || fail "In $folder steht kein Paket"
while IFS=$'\t' read -r system file signature; do
    base64 -d <<<"$signature" >"$work/signature"
    minisign -V -q -p "$work/key.pub" -x "$work/signature" -m "$folder/$file" ||
        fail "Die Unterschrift von $file ($system) passt nicht zu EP_UPDATE_KEY. So nimmt keine App das Update an."
    # Die App vergleicht diesen Stand. Er ist mit unterschrieben.
    grep -q "version:$release\$" "$work/signature" || fail "$file ($system) ist für einen anderen Stand unterschrieben"
    echo "$system: passt"
done <"$work/packages"
