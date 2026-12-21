#!/bin/sh
# Baut alle Proben. Der Zwischenordner wird jedes Mal geleert, weil Trunk 0.22.3
# sonst JavaScript-Dateien der vorigen Probe mit übernimmt.
set -eu
cd "$(dirname "$0")"
for name in leptos dioxus yew; do
  rm -rf target/wasm-bindgen
  (cd "$name" && trunk build --release)
done
