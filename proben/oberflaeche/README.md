# Proben für die Wahl des Oberflächen-Frameworks

Wegwerf-Code zu Issue #2: Projekte anzeigen, eines anlegen, nach dem Neuladen ohne Netz noch da. Nicht für die App übernehmen.

Nötig sind Rust mit dem Ziel `wasm32-unknown-unknown`, `trunk` 0.22.3, `wasm-bindgen-cli` 0.2.130, `wasm-opt` (binaryen) und Playwright für Node. Der Tauri-Test läuft nur unter Linux mit `webkit2gtk-4.1` und `WebKitWebDriver`.

```sh
./build.sh
node test/browser.mjs leptos   # oder dioxus, yew

cd tauri
TAURI_CONFIG='{"build":{"frontendDist":"../leptos/dist"}}' cargo build --release --features custom-protocol
cp target/release/probe-tauri target/probe-leptos
cd ..
xvfb-run -a node test/tauri.mjs leptos 4501
```

`shared` enthält Speicher (IndexedDB), Service Worker und Eingabeprüfung, die alle Proben gleich nutzen.
