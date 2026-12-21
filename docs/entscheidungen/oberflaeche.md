# Framework für die Oberfläche

> **Entschieden am 21.12.2026: Leptos 0.8.** Die Entscheidung des Projektinhabers steht in [#87](https://github.com/WRDoll770/EventPlanner/issues/87).

## Entscheidung und Gründe

**Leptos 0.8, nur im Browser gerechnet (CSR), für Website und Tauri-App.**

- In der Probe lieferte es die kleinste Seite: 52 kB statt 123 kB bei Dioxus.
- Es ist das einzige der drei, für das Tauri eine [eigene Anleitung](https://v2.tauri.app/start/frontend/leptos/) hat. Sie wurde zuletzt am 22.02.2025 geändert und beschreibt noch Leptos 0.6. Die Probe lief trotzdem mit Leptos 0.8 und Tauri 2.13.
- Unser Einsatz, eine Website und dieselbe Seite in Tauri, ist damit vollständig abgedeckt.

**Das größte Risiko ist die Pflege.** Der Hauptentwickler schrieb im Mai 2026, Leptos sei fertig und werde nur noch [„lightly maintained“](https://github.com/leptos-rs/leptos/issues/4707). Seitdem erschienen trotzdem vier stabile Versionen und mehrere Vorabversionen von 0.9. Wir sollten aber damit rechnen, Fehler im Framework notfalls selbst zu beheben.

**Dioxus war die Alternative**, falls bezahlte Pflege wichtiger gewesen wäre als eine kleine Seite. Technisch hat es alle Prüfungen ebenso bestanden.

## Vergleich

| | Leptos | Dioxus | Yew |
| --- | --- | --- | --- |
| Letzte stabile Version | [0.8.23](https://crates.io/crates/leptos/versions), 31.10.2026 | [0.7.10](https://crates.io/crates/dioxus/versions), 30.07.2026 | [0.23.0](https://crates.io/crates/yew/versions), 10.03.2026 |
| Stabile Versionen seit 21.12.2025 | 7 | 8 | 2 |
| Nächste Version | 0.9.0-rc2, 04.12.2026 | 0.8.0-alpha.4, 27.11.2026 | keine Vorabversion |
| Lizenz | MIT | MIT oder Apache 2.0 | MIT oder Apache 2.0 |
| Start und Speichern ohne Netz im Browser | bestanden | bestanden | bestanden |
| In Tauri 2.13.1 unter Linux | bestanden | bestanden | bestanden |
| WebGL2 für 3D nutzbar | ja | ja | ja |
| Größe der Probe, mit Brotli | **52 kB** | 123 kB | 59 kB |
| Größe der Probe, unkomprimiert | 170 kB | 400 kB | 184 kB |
| Zeilen für dieselbe Oberfläche | 73 | 83 | 112 |

Versionen und Daten stammen aus dem Paketverzeichnis von crates.io, abgerufen am 21.12.2026. Die Lizenzen stehen so in den veröffentlichten Paketen.

### Pflege

- **Leptos:** Der Hauptentwickler plant keine großen neuen Funktionen und sucht weitere Betreuer. Mehrere Personen haben Hilfe angeboten ([Issue 4707](https://github.com/leptos-rs/leptos/issues/4707), Mai 2026, gelesen in einer Kopie vom 27.09.2026). Ob jemand die Betreuung übernommen hat, konnten wir nicht klären.
- **Dioxus:** Das Team wechselte am 10.09.2026 zur Firma Cognition. Es will Dioxus weiter pflegen, ein Entwickler soll das in Vollzeit tun. Mehr investiert wird aber vor allem in [Dioxus-Native und Blitz](https://cognition.com/blog/welcoming-dioxus), nicht in den Einsatz im Browser ([Ankündigung von Dioxus](https://dioxuslabs.com/blog/joining-cognition/)). Seit Ende Juli gab es vom Hauptpaket nur Vorabversionen.
- **Yew:** Zwischen 0.21 (29.09.2023) und 0.22 (08.12.2025) lagen über zwei Jahre. Seitdem gab es [0.23](https://newreleases.io/project/github/yewstack/yew/release/yew-v0.23.0).
- **Sycamore** wurde nur nach Versionen geprüft und nicht gebaut: [0.9.4](https://crates.io/crates/sycamore/versions) vom 06.10.2026, zwei stabile Versionen in zwölf Monaten.

Die Proben für Leptos und Dioxus lassen sich ohne Änderung auch mit 0.9.0-rc2 und 0.8.0-alpha.4 übersetzen. Getestet wurden diese Vorabversionen nicht.

### Barrierefreiheit

Alle drei erzeugen normales HTML. Überschrift, Beschriftungen, Meldungen und Liste kamen in allen Proben gleich beim Browser an, und das Anlegen ging nur mit der Tastatur. Mit einem Screenreader wurde nicht getestet.

Fertige barrierefreie Bausteine sind bei keinem ein klarer Vorteil:

- Leptos: [`thaw`](https://crates.io/crates/thaw/versions) zuletzt am 03.08.2025, [`radix-leptos`](https://crates.io/crates/radix-leptos/versions) am 22.09.2025
- Dioxus: [`dioxus-primitives`](https://crates.io/crates/dioxus-primitives/versions) auf crates.io nur als 0.0.0 vom 13.04.2025

Deshalb am besten HTML-Elemente wie `<dialog>`, `<details>` und `<select>` nutzen und jede Seite mit der Tastatur testen.

## So wurde geprüft

Beide Favoriten und zusätzlich Yew zeigen dieselbe kleine Oberfläche: Projekte auflisten, eines anlegen, nach dem Neuladen ohne Netz noch da. Speicher, Service Worker und Eingabeprüfung sind gemeinsamer Code.

- **Browser:** Chromium legt ein Projekt an, der Testserver wird beendet und das Netz getrennt. Die Seite startet neu, zeigt das Projekt und legt ein zweites an.
- **Tauri:** Projekt anlegen, App beenden, neu starten, Projekt noch da. Nur unter Linux geprüft, nicht unter macOS und Windows.
- **Größe:** Release-Build mit `opt-level = "z"`, LTO und `wasm-opt -Oz`, alle Dateien der Seite zusammen, 1 kB = 1000 Byte. Alle drei wurden mit Trunk gebaut, nicht mit dem eigenen Werkzeug von Dioxus. Eine echte App wird deutlich größer.

**Code der Proben:** [Leptos](https://github.com/WRDoll770/EventPlanner/tree/4a512a816e3f1376ccac71d2ec185061b5be2fc4/proben/oberflaeche/leptos), [Dioxus](https://github.com/WRDoll770/EventPlanner/tree/4a512a816e3f1376ccac71d2ec185061b5be2fc4/proben/oberflaeche/dioxus), [Yew](https://github.com/WRDoll770/EventPlanner/tree/4a512a816e3f1376ccac71d2ec185061b5be2fc4/proben/oberflaeche/yew), [Tests und Anleitung](https://github.com/WRDoll770/EventPlanner/tree/4a512a816e3f1376ccac71d2ec185061b5be2fc4/proben/oberflaeche). Er ist nur über diese Links erreichbar und nicht Teil von `main`.

## Was daraus folgt

- **Version:** Mit 0.8 beginnen und auf 0.9 wechseln, sobald es fertig ist.
- **Ausstieg offen halten:** Fachregeln, Speicher und Abgleich bleiben in eigenen Paketen ohne Leptos. Dann müsste bei einem Wechsel nur die Oberfläche neu gebaut werden.
- **2D und 3D:** Die Ansichten zeichnen direkt in ein Canvas-Element. Das ging in allen drei Proben.
- **JavaScript:** Ein kleiner Service Worker bleibt nötig, damit die Website ohne Netz startet. In der Probe sind es etwa 30 Zeilen.
- **Safari löscht Daten:** Safari kann alles, was eine Website speichert, nach [sieben Tagen Nutzung ohne Besuch der Seite](https://webkit.org/?p=10218) löschen. Das betrifft jedes Framework, und noch nicht gesendete Änderungen wären weg. Als installierte Web-App gilt das laut WebKit nicht. Dafür gibt es Issue #85.
