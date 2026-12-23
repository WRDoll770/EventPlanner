#!/usr/bin/env bash
# Hängt den kurzen Commit an die Dateinamen der gebauten Pakete:
#   scripts/name-packages.sh COMMIT ORDNER
# Aus „Event Planner_0.1.0_amd64.deb“ wird „Event Planner_0.1.0_amd64_1a2b3c4.deb“.
# Tauri kann das nicht selbst, und in der Versionsnummer nimmt Windows nur Zahlen an.
set -euo pipefail

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

[ $# -eq 2 ] || fail "Aufruf: $0 COMMIT ORDNER"
[[ $1 =~ ^[0-9a-fA-F]{7,}$ ]] || fail "„$1“ ist kein Commit"
# So kurz zeigt ihn auch die App, siehe crates/ep-version.
commit=${1:0:7}

found=0
for file in "$2"/deb/*.deb "$2"/appimage/*.AppImage "$2"/dmg/*.dmg "$2"/nsis/*.exe; do
    [ -f "$file" ] || continue
    found=1
    # Ein zweiter Aufruf ändert nichts mehr.
    [[ $file == *"_$commit".* ]] && continue
    mv "$file" "${file%.*}_$commit.${file##*.}"
done
[ "$found" = 1 ] || fail "In $2 liegt kein Paket"
