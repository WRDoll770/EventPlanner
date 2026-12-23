#!/usr/bin/env bash
# Prüft scripts/name-packages.sh mit leeren Dateien statt echten Paketen.
set -euo pipefail
cd "$(dirname "$0")"

folder=$(mktemp -d)
trap 'rm -r "$folder"' EXIT

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

build() {
    mkdir -p "$folder/$1"/{deb,appimage,dmg,nsis}
    touch "$folder/$1/deb/Event Planner_0.1.0_amd64.deb" \
        "$folder/$1/appimage/Event Planner_0.1.0_amd64.AppImage" \
        "$folder/$1/dmg/Event Planner_0.1.0_universal.dmg" \
        "$folder/$1/dmg/bundle_dmg.sh" \
        "$folder/$1/nsis/Event Planner_0.1.0_x64-setup.exe"
}

names() { (cd "$folder/$1" && find . -type f | LC_ALL=C sort); }

build one
./name-packages.sh 1a2b3c4d5e6f708192a3b4c5d6e7f8091a2b3c4d "$folder/one"
# Ein zweiter Aufruf hängt nichts doppelt an.
./name-packages.sh 1a2b3c4 "$folder/one"
expected="./appimage/Event Planner_0.1.0_amd64_1a2b3c4.AppImage
./deb/Event Planner_0.1.0_amd64_1a2b3c4.deb
./dmg/Event Planner_0.1.0_universal_1a2b3c4.dmg
./dmg/bundle_dmg.sh
./nsis/Event Planner_0.1.0_x64-setup_1a2b3c4.exe"
[ "$(names one)" = "$expected" ] || fail "Falsche Namen: $(names one)"

build two
./name-packages.sh 5d6e7f8 "$folder/two"
same=$(comm -12 <(names one) <(names two))
[ "$same" = "./dmg/bundle_dmg.sh" ] || fail "Gleiche Namen trotz anderem Commit: $same"

mkdir "$folder/empty"
for arguments in "1a2b3c4 $folder/empty" "main $folder/two" "1a2b3c $folder/two"; do
    # shellcheck disable=SC2086
    if ./name-packages.sh $arguments 2>/dev/null; then
        fail "Kein Fehler bei: $arguments"
    fi
done
echo "Die Namen der Pakete stimmen"
