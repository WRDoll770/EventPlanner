# Website

Oberfläche des Event Planners, gebaut mit [Leptos](https://leptos.dev). Zurzeit gibt es Projekte mit Checkliste, Material mit einzelnen Geräten, Packlisten, den Stromplaner, den DMX-Planer, 3D-Modelle, ein Wiki und die Auswahl bei Konflikten. Gelöschtes lässt sich wiederherstellen. Projekte lassen sich als Kalenderdatei (`.ics`) herunterladen, auch ohne Netz. Liefert der Hauptserver die Website aus, meldet man sich dort an, gibt mit „Kurz teilen“ Dateien per QR-Code weiter, legt unter „Mein Konto“ App-Passwörter für [Kalender-Apps](../../docs/KALENDER.md) an, und Admins verwalten Personen und Rechte und legen den [temporären Server](../../docs/TEMPORAERER-SERVER.md) fest. Der lokale Admin richtet dort auch die Anmeldung über Keycloak ein. Die Einträge gleichen sich dann mit ihm ab, siehe [ABGLEICH.md](../../docs/ABGLEICH.md). Ohne Hauptserver bleibt alles in diesem Browser.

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

Unten in der Seitenleiste steht die Version. Den Commit dazu kennt die Website nur, wenn beim Bauen `EP_COMMIT` gesetzt ist, zum Beispiel mit `EP_COMMIT=$(git rev-parse HEAD) trunk build --release`.

Mit Hauptserver und Anmeldung, aus dem Hauptordner:

```sh
mkdir -p target/data
EP_DATA_DIR=target/data EP_WEB_DIR=crates/ep-web/dist cargo run --package ep-server
```

## Klicktest

Er prüft die Dateien aus `dist/` in Chromium, auch ohne Netz, mit zwei Tabs und mit zwei Browsern. Für die Anmeldung startet er den echten Hauptserver.

```sh
trunk build --release
cargo build --locked --package ep-server
cd e2e
npm ci
npx playwright install chromium
npm test
```

`failover.test.mjs` schaltet einen von zwei Hauptservern ab. Es braucht `openssl` und die Namen `s1.planer.localhost` und `s2.planer.localhost`. Führen sie nicht von selbst auf deinen Rechner, trag sie in `/etc/hosts` ein:

```
127.0.0.1 s1.planer.localhost s2.planer.localhost
```

`npm run keycloak` prüft zusätzlich den ganzen Weg mit einem echten Keycloak: einrichten, testen, aktivieren, anmelden, abschalten. Es braucht Docker oder ein entpacktes Keycloak, siehe `e2e/keycloak.mjs`.

## Aufbau

- `ep-core` prüft Eingaben und berechnet Projekte aus den Änderungen.
- `planner-core` rechnet Strom und DMX, `ep-planner` macht daraus Änderungen für den Verlauf. Die Oberfläche dazu steht in `src/power` und `src/dmx`. Beide laden Geräte aus MVR-Dateien (`src/power/import_dialog.rs`) und aus einzelnen GDTF-Dateien (`src/power/gdtf_dialog.rs`). Vor dem Lesen prüft `ep-gdtf` die GDTF-Datei.
- `src/dmx/view.rs` rechnet zwischen Bildpunkten und Metern um, `src/dmx/map.rs` zeichnet den Plan von oben als SVG. In 3D zeichnet ihn `model-viewer/src/plan.js`, verbunden über `src/dmx/space.rs`.
- `ep-web-store` speichert die Änderungen im Browser. Es kennt Leptos nicht.
- `src/access.rs` zeigt Einrichtung und Anmeldung, `src/session.rs` weiß, wer angemeldet und ob der Server erreichbar ist.
- `src/join_page.rs` macht einen neuen Server zum zweiten, siehe [Verbinden](../../docs/ZWEITER-SERVER.md#verbinden).
- `src/servers.rs` wählt zwischen den beiden Hauptservern und nimmt die Anmeldung mit, siehe [Wechsel auf den Geräten](../../docs/ZWEITER-SERVER.md#wechsel-auf-den-geräten).
- `src/sync.rs` gleicht mit dem Hauptserver ab, `src/refused.rs` zeigt, was er abgelehnt hat.
- `src/gdtf_page.rs` zeigt die GDTF-Ablage. Hochladen geht über dieselbe Liste wie bei den Dateien im Projekt, siehe `src/files/uploads.rs`. Geprüft wird vorher mit `ep-gdtf`.
- `src/plugin_list.rs` und `src/plugin_page.rs` zeigen den Plugin-Share. `src/plugin_dialog.rs` ändert die Angaben eines Plugins, `src/plugin_version_dialog.rs` lädt eine Version hoch.
- `src/temp_share/` teilt Dateien kurz, siehe [Tempshare](../../docs/server.md#tempshare). Den Stand führt `ep-sync` ohne Netz und Uhr, `connection.rs` liest dem Server die Dateien vor. In der Desktop-App macht das die App, und `desktop.rs` zeigt nur ihren Stand. Der QR-Code entsteht im Browser. Welche Adresse in welchem der beiden Codes steht, entscheidet `Ways` in `ep-sync`.
- `src/receive/` zeigt in der Desktop-App, was sie gerade empfängt. Laden, Prüfen und Löschen macht `ep-app`.
- `src/temp_server/` legt den PC fest, der ohne Hauptserver einspringt. In der Desktop-App lässt man dort Geräte und Browser herein und findet die Adresse für Browser. Was die App gerade tut, kommt über `src/desktop.rs`.
- `src/lan_page.rs` ersetzt alles andere, wenn die Seite von einem temporären Server stammt. Browser lesen dort nur mit, und die Seite speichert nichts.
- `src/backup_hint.rs` warnt Admins, wenn es keine guten Backups des Servers gibt. Der Hinweis kommt erst nach dem Laden und steht darum wie alle Hinweise zu Verbindung, temporärem Server und abgelehnten Änderungen unten im Bild (`late-hints`), damit er die Seite nicht verschiebt.
- `src/version_page.rs` zeigt die eigene Version und die des Servers. `ep-version` kennt den Commit.
- `src/state.rs` hält den gemeinsamen Zustand, die übrigen Dateien sind Seiten und Fenster.
- `src/chat.rs` weiß, was im Chat neu und was stumm ist, `src/chat_sync.rs` gleicht das mit den anderen Geräten der Person ab, `src/push.rs` meldet den Browser für Benachrichtigungen bei geschlossener Website an, `src/chat_page.rs` zeigt ihn, `src/notification.rs` benachrichtigt über den Browser.
- `src/composer.rs` ist das Eingabefeld im Chat, `src/text_format.rs` formatiert darin markierten Text, `src/recorder.rs` nimmt Sprachnachrichten auf, `src/attachment_view.rs` zeigt Dateien an Nachrichten.
- `src/transfer.rs` lädt eine Datei in Teilen hoch und kennt den Chat nicht. `src/outgoing.rs` schickt damit Nachrichten mit Dateien ab. Bis dahin liegen sie in einer eigenen Datenbank des Browsers, auch in der Desktop-App.
- `src/files/uploads.rs` lädt Dateien ins Projekt und in die GDTF-Ablage hoch. Dateien fürs Projekt liegen bis zur Bestätigung des Servers in einer eigenen Datenbank des Browsers, auch in der Desktop-App, siehe [Dateien ohne Verbindung hinzufügen](../../docs/ARCHITEKTUR.md#dateien-ohne-verbindung-hinzufügen). Arbeitet die Desktop-App ganz ohne Server, gibt er sie gleich an die App. `src/files/handed.rs` zeigt dort Dateien, die mit einem Projekt [ins Konto gehen](../../docs/ARCHITEKTUR.md#dateien-ganz-ohne-server).
- `src/markdown.rs` zeigt den Text des Wikis an. Er gilt als fremd, darum entsteht daraus nie HTML als Text. Bitte dort kein `inner_html` einbauen.
- `model-viewer/` zeigt 3D-Modelle und den DMX-Plan in 3D und ist JavaScript, weil es auf [three.js](https://threejs.org) aufbaut. Gebaut liegt es in `assets/`, darum braucht `trunk build` kein Node. Nach einer Änderung in `model-viewer/src` dort `npm ci && npm run build` ausführen und alles zusammen einchecken.
- `src/file_view.rs` zeigt Bilder, PDF und Texte aus einem Projekt. Welche Dateien das sind, entscheidet `ep-core`.
- `pdf-viewer/` zeichnet PDF mit [PDF.js](https://mozilla.github.io/pdf.js/), weil Handys und die Desktop-App unter Linux PDF nicht selbst in einer Seite zeigen. Gebaut wird es wie `model-viewer/`. Ohne Netz ist es nicht dabei, denn die Dateien fehlen dann auch.
- `src/shared_model.rs` lädt gewählte Modelle (`.glb`) für alle zum Server und holt das gemeinsame. Name, Prüfsumme, Startpunkt und Ausrichtung stehen am Projekt im Verlauf, die Regeln dazu in `ep-core`. Den Inhalt hält `ep-web-store` getrennt davon: das eigene Modell, bis es beim Server ist, und das zuletzt geladene gemeinsame für das Öffnen ohne Netz. Ohne Hauptserver bleibt ein Modell auf diesem Gerät. In der Desktop-App liegen Modelle in einer eigenen Datenbank im Fenster, wie die Dateien im Chat. Übernimmt die Person dort Projekte ins Konto, kommen ihre Modelle mit.
- `sw.js` lässt die Seite ohne Netz starten. Browser verlangen dafür HTTPS oder `localhost`.
- Die Schrift Archivo liegt in `assets/` und steht unter der [SIL Open Font License](assets/archivo-LICENSE.txt).

## Konflikte

Die Regeln stehen in `ep-core`. `Snapshot::current` enthält nur, was gerade gilt, auch vorläufig. Daraus lesen alle Seiten Projekte, Material und Packlisten. `Snapshot::history` enthält alle Änderungen und ist für Verläufe da.

Konflikte entstehen erst, wenn Änderungen anderer Personen in den Browser kommen. Der Abgleich trägt sie in die Datenbank des Kontos ein, `event-planner-` und dahinter die Kennung:

| Wo | Was |
| --- | --- |
| `settings`, `device` und `key` | Kennung und geheimer Schlüssel dieses Browsers, entstehen beim ersten Speichern |
| `settings`, `author` | Kennung des angemeldeten Kontos, trägt schon die Anmeldung ein |
| `settings`, `may_resolve` | `true`, wenn die Person Konflikte entscheiden darf. Das steuert nur die Anzeige, endgültig prüft der Server. |
| `settings`, `names` | Namen als JSON-Objekt, Kennung als Schlüssel |
| `settings`, `absent` | wer gesperrt (`blocked`) oder gelöscht (`deleted`) ist, genauso aufgebaut |
| `settings`, `hidden_bookings` | Material, Menge und Zeitraum aus Projekten, die die Person nicht lesen darf, als JSON wie in der Nachricht des Servers |
| `changes` | je bestätigter Änderung `confirmed` und ob der Verfasser entscheiden durfte (`may_resolve`). In `receipt` steht die Bestätigung des Servers, damit er den Eintrag nach dem Einspielen eines Backups wieder aufnimmt. |
| `decisions` | alle Entscheidungen, die der Server angenommen hat, mit `confirmed: true` und `receipt` |

Eine eigene Entscheidung bleibt mit `confirmed: false` liegen, bis der Server sie bestätigt. Kam jemand zuvor, darf sie dort bleiben: Die Seite zeigt dann, wer was entschieden hat, und entfernt sie nach „Verstanden“. Dasselbe gilt, wenn das Recht inzwischen fehlt: Der Server lehnt sie ab, und die Frage bleibt offen.

`e2e/conflicts.test.mjs` prüft Regeln und Ansichten im Einzelnen und spielt den Server selbst. `e2e/conflicts-server.test.mjs` prüft die wichtigsten Abläufe mit dem echten Server.
