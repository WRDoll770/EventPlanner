# Website

Oberfläche des Event Planners, gebaut mit [Leptos](https://leptos.dev). Zurzeit gibt es Projekte mit Checkliste, Material mit einzelnen Geräten, Packlisten, den Stromplaner, den DMX-Planer und ein Wiki. Projekte lassen sich als Kalenderdatei (`.ics`) herunterladen, auch ohne Netz. Alles liegt nur im Browser, einen Server gibt es dafür noch nicht.

## Starten

Einmalig einrichten:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk --version 0.22.3
```

Danach in diesem Ordner:

```sh
trunk serve            # http://127.0.0.1:8080, lädt nach jeder Änderung neu
trunk build --release  # fertige Dateien in dist/
```

## Klicktest

Er prüft die Dateien aus `dist/` in Chromium, auch ohne Netz und mit zwei Tabs.

```sh
trunk build --release
cd e2e
npm ci
npx playwright install chromium
npm test
```

## Aufbau

- `ep-core` prüft Eingaben und berechnet Projekte aus den Änderungen.
- `planner-core` rechnet Strom und DMX, `ep-planner` macht daraus Änderungen für den Verlauf. Die Oberfläche dazu steht in `src/power` und `src/dmx`.
- `src/dmx/view.rs` rechnet zwischen Bildpunkten und Metern um, `src/dmx/map.rs` zeichnet die Draufsicht als SVG.
- `ep-web-store` speichert die Änderungen im Browser. Es kennt Leptos nicht.
- `src/state.rs` hält den gemeinsamen Zustand, die übrigen Dateien sind Seiten und Fenster.
- `src/markdown.rs` zeigt den Text des Wikis an. Er gilt als fremd, darum entsteht daraus nie HTML als Text. Bitte dort kein `inner_html` einbauen.
- `sw.js` lässt die Seite ohne Netz starten. Browser verlangen dafür HTTPS oder `localhost`.
- Die Schrift Archivo liegt in `assets/` und steht unter der [SIL Open Font License](assets/archivo-LICENSE.txt).
