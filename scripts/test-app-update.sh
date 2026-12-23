#!/usr/bin/env bash
# Installiert eine alte App, klickt darin auf „Update“ und prüft, dass danach die neue
# läuft und alle Daten noch da sind. Baut dafür zwei Stände mit einem eigenen
# Schlüssel. Läuft auf Linux, macOS und Windows (Git Bash):
#   scripts/test-app-update.sh [ZIEL VON CARGO]
# Vorher die Website bauen, siehe crates/ep-app/README.md. Der Test installiert
# wirklich, unter Linux auch das deb-Paket mit sudo.
set -euo pipefail
cd "$(dirname "$0")/.."

target=${1:-}
cli=(npx --yes @tauri-apps/cli@2.13.1)
bundles=target/${target:+$target/}release/bundle
# Unter macOS führt der Pfad von mktemp über einen Link. Eine App, die über einen
# Link gestartet ist, aktualisiert Tauri aus Sicherheitsgründen nicht.
folder=$(cd "$(mktemp -d)" && pwd -P)
trap 'rm -rf "$folder"' EXIT
commit=$(git rev-parse HEAD)

fail() {
    echo "Fehler: $*" >&2
    exit 1
}

case $(uname -s) in
    Linux) kinds=appimage,deb ;;
    Darwin) kinds=app ;;
    *) kinds=nsis ;;
esac

"${cli[@]}" signer generate --ci -p "" -w "$folder/test.key" >/dev/null
EP_UPDATE_KEY=$(cat "$folder/test.key.pub")
TAURI_SIGNING_PRIVATE_KEY=$(cat "$folder/test.key")
export EP_UPDATE_KEY TAURI_SIGNING_PRIVATE_KEY

# build ORDNER STAND
build() {
    # Pakete eines früheren Baus kämen sonst doppelt vor.
    rm -rf "$bundles"
    (cd crates/ep-app && EP_COMMIT=$commit EP_COMMIT_TIME=$2 "${cli[@]}" build --ci \
        ${target:+--target "$target"} --features update-test --bundles "$kinds" -- --locked)
    mkdir "$folder/$1"
    find "$bundles" -maxdepth 2 \( -name '*.AppImage' -o -name '*.deb' -o -name '*-setup.exe' \) \
        -type f -exec cp {} "$folder/$1" \;
    if [ -d "$bundles/macos/Event Planner.app" ]; then
        scripts/pack-mac-app.sh "$bundles/macos/Event Planner.app" "$folder/$1/app.app.tar.gz"
    fi
}

# Nur die Daten dieses Tests, nicht die der echten App.
clear_data() {
    rm -rf "${XDG_DATA_HOME:-$HOME/.local/share}/io.github.wrdoll770.eventplanner.updatetest"
}

build old 1000
build new 2000
version=$(cargo metadata --no-deps --format-version 1 | jq -r '.packages[] | select(.name == "ep-app").version')
scripts/sign-packages.sh "$version+2000" "$commit" "$folder/new" "$folder/update"
run=(cargo run --locked -p ep-app --features update-test,custom-protocol --example update_test --)
cargo build --locked -p ep-app --features update-test,custom-protocol --example update_test

case $kinds in
    appimage,deb)
        run=(xvfb-run --auto-servernum "--server-args=-screen 0 1280x1024x24 -noreset" dbus-run-session -- "${run[@]}")
        app=$folder/app.AppImage
        cp "$folder"/old/*.AppImage "$app"
        chmod +x "$app"
        clear_data
        echo "AppImage:"
        # So läuft es auch ohne FUSE.
        APPIMAGE_EXTRACT_AND_RUN=1 "${run[@]}" "$app" "$folder/update"
        cmp "$app" "$folder"/new/*.AppImage || fail "Das AppImage wurde nicht ersetzt"
        clear_data
        echo "deb:"
        sudo dpkg -i "$folder"/old/*.deb
        "${run[@]}" /usr/bin/event-planner "$folder/update"
        sudo dpkg -r event-planner
        ;;
    app)
        mkdir "$folder/installed"
        tar -xzf "$folder/old/app.app.tar.gz" -C "$folder/installed"
        "${run[@]}" "$folder/installed/Event Planner.app/Contents/MacOS/event-planner" "$folder/update"
        ;;
    nsis)
        # `/S` installiert ohne Fragen in den Ordner der Person. Git Bash machte aus
        # einem einzelnen Schrägstrich sonst einen Pfad.
        MSYS_NO_PATHCONV=1 "$(find "$folder/old" -name '*-setup.exe')" /S
        "${run[@]}" "$(cygpath "$LOCALAPPDATA")/Event Planner/event-planner.exe" "$(cygpath -m "$folder/update")"
        ;;
esac
