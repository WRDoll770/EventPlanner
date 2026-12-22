# Website

Oberfläche des Event Planners, gebaut mit [Leptos](https://leptos.dev). Zurzeit gibt es Projekte mit Checkliste, Material mit einzelnen Geräten, Packlisten, den Stromplaner, den DMX-Planer, 3D-Modelle, ein Wiki und die Auswahl bei Konflikten. Projekte lassen sich als Kalenderdatei (`.ics`) herunterladen, auch ohne Netz. Alles liegt nur im Browser, einen Server gibt es dafür noch nicht.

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

Er prüft die Dateien aus `dist/` in Chromium, auch ohne Netz, mit zwei Tabs und mit zwei Browsern.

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
- `model-viewer/` zeigt 3D-Modelle und ist JavaScript, weil es auf [three.js](https://threejs.org) aufbaut. Gebaut liegt es in `assets/`, darum braucht `trunk build` kein Node. Nach einer Änderung in `model-viewer/src` dort `npm ci && npm run build` ausführen und alles zusammen einchecken.
- Modelle (`.glb`) liegen zurzeit nur in diesem Browser. `ep-web-store` hält sie getrennt vom Verlauf.
- `sw.js` lässt die Seite ohne Netz starten. Browser verlangen dafür HTTPS oder `localhost`.
- Die Schrift Archivo liegt in `assets/` und steht unter der [SIL Open Font License](assets/archivo-LICENSE.txt).

## Konflikte

Die Regeln stehen in `ep-core`. `Snapshot::current` enthält nur, was gerade gilt, auch vorläufig. Daraus lesen alle Seiten Projekte, Material und Packlisten. `Snapshot::history` enthält alle Änderungen und ist für Verläufe da.

Konflikte entstehen erst, wenn Änderungen anderer Personen in den Browser kommen. Dafür fehlen noch Anmeldung und Abgleich. Sie müssen in die Datenbank `event-planner` eintragen:

| Wo | Was |
| --- | --- |
| `settings`, `author` | Kennung des angemeldeten Kontos |
| `settings`, `may_resolve` | `true`, wenn die Person Konflikte entscheiden darf. Das steuert nur die Anzeige, endgültig prüft der Server. |
| `settings`, `names` | Namen als JSON-Objekt, Kennung als Schlüssel |
| `changes` | je bestätigter Änderung `confirmed` und ob der Verfasser entscheiden durfte (`may_resolve`) |
| `decisions` | alle Entscheidungen, die der Server angenommen hat, mit `confirmed: true` |

Eine eigene Entscheidung bleibt mit `confirmed: false` liegen, bis der Server sie bestätigt. Kam jemand zuvor, darf sie dort bleiben: Die Seite zeigt dann, wer was entschieden hat, und entfernt sie nach „Verstanden“.
