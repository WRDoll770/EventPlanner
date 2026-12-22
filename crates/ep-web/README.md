# Website

Oberfläche des Event Planners, gebaut mit [Leptos](https://leptos.dev). Zurzeit gibt es Projekte mit Checkliste, Material mit einzelnen Geräten, Packlisten und den Stromplaner. Projekte lassen sich als Kalenderdatei (`.ics`) herunterladen, auch ohne Netz. Liefert der Hauptserver die Website aus, meldet man sich dort an. Die Einträge liegen aber noch nur im Browser, das Senden an den Server fehlt (#21).

## Starten

Einmalig einrichten:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk --version 0.22.3
```

Danach in diesem Ordner:

```sh
trunk serve            # http://127.0.0.1:8081, lädt nach jeder Änderung neu
trunk build --release  # fertige Dateien in dist/
```

Mit Hauptserver und Anmeldung, aus dem Hauptordner:

```sh
mkdir -p target/data
EP_DATA_DIR=target/data EP_WEB_DIR=crates/ep-web/dist cargo run --package ep-server
```

## Klicktest

Er prüft die Dateien aus `dist/` in Chromium, auch ohne Netz und mit zwei Tabs. Für die Anmeldung startet er den echten Hauptserver.

```sh
trunk build --release
cargo build --locked --package ep-server
cd e2e
npm ci
npx playwright install chromium
npm test
```

## Aufbau

- `ep-core` prüft Eingaben und berechnet Projekte aus den Änderungen.
- `planner-core` rechnet den Strom, `ep-planner` macht daraus Änderungen für den Verlauf. Die Oberfläche dazu steht in `src/power`.
- `ep-web-store` speichert die Änderungen im Browser. Es kennt Leptos nicht.
- `src/access.rs` zeigt Einrichtung und Anmeldung, `src/session.rs` weiß, wer angemeldet und ob der Server erreichbar ist.
- `src/state.rs` hält den gemeinsamen Zustand, die übrigen Dateien sind Seiten und Fenster.
- `sw.js` lässt die Seite ohne Netz starten. Browser verlangen dafür HTTPS oder `localhost`.
- Die Schrift Archivo liegt in `assets/` und steht unter der [SIL Open Font License](assets/archivo-LICENSE.txt).
