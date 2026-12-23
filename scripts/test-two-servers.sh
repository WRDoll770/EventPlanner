#!/usr/bin/env bash
# Startet zwei Hauptserver als Container, lässt sie abstürzen, trennt die Leitung
# zwischen ihnen und vergleicht danach ihre Daten.
#
# Braucht Docker, Rust und das fertige Bild aus `docker compose build`. Eigene
# Daten bleiben unberührt, alles Angelegte wird am Ende gelöscht.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo test --locked --package ep-server --test two_containers -- --ignored --nocapture
