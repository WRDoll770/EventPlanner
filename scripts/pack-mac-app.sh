#!/usr/bin/env bash
# Packt eine gebaute App für macOS so, wie sie der Updater von Tauri erwartet:
#   scripts/pack-mac-app.sh ORDNER.app ZIEL.app.tar.gz
set -euo pipefail

[ $# -eq 2 ] || { echo "Aufruf: $0 ORDNER.app ZIEL.app.tar.gz" >&2; exit 1; }
[ -d "$1/Contents/MacOS" ] || { echo "$1 ist keine App für macOS" >&2; exit 1; }
# Ohne die Zusatzdateien von macOS (`._…`), die die Signatur der App ungültig machen.
COPYFILE_DISABLE=1 tar -czf "$2" -C "$(dirname "$1")" "$(basename "$1")"
