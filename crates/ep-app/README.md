# Desktop-App

Der Event Planner als App für macOS, Windows und Linux, gebaut mit [Tauri 2](https://v2.tauri.app). Sie zeigt dieselbe Oberfläche wie die [Website](../ep-web/README.md) und braucht weder Internet noch Server. Verbinden mit einem Server geht noch nicht, siehe [#22](https://github.com/WRDoll770/EventPlanner/issues/22).

## Fertige Pakete

GitHub baut sie bei jedem Pull Request und nach jeder Änderung an `main`. Sie hängen 14 Tage lang unten auf der Seite des jeweiligen Laufs unter [Desktop-App](https://github.com/WRDoll770/EventPlanner/actions/workflows/desktop.yml). Zum Herunterladen musst du bei GitHub angemeldet sein.

Die Pakete sind nicht mit einem gekauften Zertifikat unterschrieben. macOS und Windows warnen darum beim ersten Start.

## Selbst bauen

Unter Linux brauchst du die [Systembibliotheken für Tauri](https://v2.tauri.app/start/prerequisites/#linux), unter Debian und Ubuntu `libwebkit2gtk-4.1-dev` und `librsvg2-dev`. Dazu kommen Node.js und Trunk, siehe [Website](../ep-web/README.md).

```sh
cd crates/ep-web && trunk build --release
cd ../ep-app && npx @tauri-apps/cli@2.13.1 build
```

Die Pakete liegen danach in `target/release/bundle`. Zum Entwickeln läuft `trunk serve` in `crates/ep-web` und daneben `npx @tauri-apps/cli@2.13.1 dev` in diesem Ordner.

## Prüfen

`cargo test --workspace` prüft Speichern und Laden ohne Fenster und braucht keine Systembibliotheken. Alles mit Fenster steckt hinter dem Feature `window`:

```sh
cargo clippy -p ep-app --features window --all-targets -- -D warnings
cargo test -p ep-app --features window
# Klickt sich durch die echte App. Vorher die Website bauen.
cargo run -p ep-app --features window,custom-protocol --example click_test
```

## Aufbau

- `src/backend.rs` speichert mit `ep-store` und lädt den Stand.
- `src/window.rs` öffnet das Fenster und verbindet es mit dem Speicher.
- `capabilities/main.json` legt fest, was die Oberfläche darf: nur Laden und Speichern. Eine neue Funktion muss dort und in `build.rs` stehen.
- `tauri.conf.json` verbietet der Oberfläche fremde Skripte und Zugriffe aufs Netz.

## Wo die Daten liegen

| System | Ordner |
| --- | --- |
| macOS | `~/Library/Application Support/io.github.wrdoll770.eventplanner` |
| Windows | `%LOCALAPPDATA%\io.github.wrdoll770.eventplanner` |
| Linux | `~/.local/share/io.github.wrdoll770.eventplanner` |

Alle Einträge stehen in `event-planner.db`. Der Name des Ordners darf sich nicht mehr ändern, sonst findet die App vorhandene Daten nicht.
