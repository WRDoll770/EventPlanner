# Desktop-App

Der Event Planner als App für macOS, Windows und Linux, gebaut mit [Tauri 2](https://v2.tauri.app). Sie zeigt dieselbe Oberfläche wie die [Website](../ep-web/README.md) und braucht weder Internet noch Server.

## Mit oder ohne Server

Beim ersten Start fragt die App, ob du dich mit einem Server verbinden oder ohne arbeiten willst. Das lässt sich später ändern, links unten oder auf der Seite zum Anmelden.

- **Mit Server:** Adresse eingeben und anmelden, mit dem lokalen Konto oder über Keycloak. Danach gleicht die App von selbst ab und startet auch offline mit deinen Daten. Die Adresse muss mit `https://` beginnen, nur auf dem eigenen Rechner genügt `http://`.
- **Ohne Server:** Alles bleibt auf diesem Rechner. Meldest du dich später an einem Server an, bietet die Seite „Projekte“ an, einzelne davon zu übernehmen. Ihr Verlauf und das Material auf ihren Packlisten kommen mit. Ihre Dateien laden danach im Hintergrund hoch. Ohne Server stehen sie danach unter „Gelöschtes“ und lassen sich dort wiederherstellen.

Für die Anmeldung über Keycloak oder Ähnliches öffnet die App deinen normalen Browser. Danach geht es in der App von selbst weiter. Wie das abgesichert ist, steht in [docs/server.md](../../docs/server.md#desktop-app-und-keycloak).

Wiki-Seiten und Material, das auf keiner übernommenen Packliste steht, bleiben auf dem Rechner.

## Dateien kurz teilen

Unter „Kurz teilen“ gibst du Dateien per QR-Code weiter, solange du an einem Server angemeldet bist und das Recht dazu hast. Die App liest sie direkt von der Festplatte. Änderst du eine Datei danach, lässt sie sich nicht mehr laden, bis du sie neu auswählst.

- **Im selben Netz:** Steht dort kein Server, schickt die App die Dateien direkt. Fragt die Firewall danach, erlaube ihr eingehende Verbindungen.
- **Ohne Internet:** Springt der [temporäre Server](../../docs/TEMPORAERER-SERVER.md#dateien-kurz-teilen) ein, läuft das Teilen über ihn. Mit Internet stehen beide Codes da. Hat nur ein anderes Gerät Internet, geht es [darüber auch online](../../docs/TEMPORAERER-SERVER.md#über-die-brücke-online-teilen), wenn dort jemand zustimmt.
- **Fenster schließen:** Die App fragt nach und teilt auf Wunsch im Hintergrund weiter. Unter macOS und Windows zeigt das ein Symbol neben der Uhr, unter Linux bleibt das Fenster klein in der Leiste. Ist die Zeit um, beendet sich die App von selbst.
- **Netz weg:** Die App verbindet sich von selbst neu, und die Links gelten weiter. Downloads gehen weiter, wenn sie nach höchstens 60 Sekunden zurück ist.
- **Ruhezustand:** Solange jemand lädt, schläft der Rechner nicht von selbst ein. Klappst du ihn zu, kann er trotzdem einschlafen.

## Geteilte Dateien empfangen

Unter „Empfangen“ fügst du den Link ein, den du über „Kurz teilen“ bekommen hast, und wählst einen Ordner. Ein Konto oder ein Server ist dafür nicht nötig.

- **Abbruch:** Die App lädt von selbst weiter, auch nach einem Neustart. Bis eine Datei ganz da und geprüft ist, endet ihr Name auf `.teil`.
- **Nur vorübergehend behalten:** Nach der gewählten Zeit löscht die App ihre Kopie. War sie dann aus, holt sie das beim nächsten Start nach. Hast du die Datei verändert, fragt sie vorher. Was du woandershin kopiert hast, bleibt.
- **Im selben Netz:** Zwischen zwei Apps ist die Übertragung verschlüsselt. Geht das unter einer Adresse nicht, fragt die App, bevor sie etwas überträgt.

## Dateien offline behalten

Bei jeder Datei und jedem Ordner eines Projekts steht der Knopf „Offline“. Was du dort auswählst, speichert die App auf diesem Rechner und hält es aktuell, solange die Verbindung steht. Ohne Verbindung öffnet sie die Kopie. Beim Abmelden löscht sie alle Kopien. Die Regeln stehen in [docs/ARCHITEKTUR.md](../../docs/ARCHITEKTUR.md#dateien-offline-behalten).

## Dateien ganz ohne Server

Auch ohne Server legst du Dateien in Projekten ab, siehst sie an, ordnest sie und speicherst sie bei den Downloads. Sie liegen nur auf diesem Rechner, also denk an ein Backup des Datenordners. Übernimmst du ein Projekt in ein Konto, zeigt die Seite „Dateien“ dort, was noch hochlädt. Bis der Server eine Datei hat, bleibt sie hier. Die Regeln stehen in [docs/ARCHITEKTUR.md](../../docs/ARCHITEKTUR.md#dateien-ganz-ohne-server).

## Ton und Video

Der Player in der Oberfläche holt sich nur die Teile einer Datei, die er gerade braucht, so wie auf der Website. Er fragt dafür die App. Sie holt jeden Teil mit deiner Anmeldung vom Hauptserver, höchstens 1 MB auf einmal, und der prüft jedes Mal deine Rechte. Gespeichert wird dabei nichts. Ohne Verbindung spielt sie nur ab, was du [offline behältst](#dateien-offline-behalten).

- **Windows und macOS:** Die Adresse gehört zu einem eigenen Schema (`media`), das es nur im Fenster der App gibt.
- **Linux:** WebKitGTK spielt nur ab, was über HTTP kommt. Die App lauscht dort auf `127.0.0.1`. In der Adresse steht ein zufälliges Geheimnis, das bei jedem Start neu ist. Andere Programme und Websites kennen es nicht und bekommen keine Antwort.

Welche Formate laufen, hängt vom System ab. Unter Linux brauchen MP4-Videos meist das Paket `gstreamer1.0-libav`.

In der Dateiliste zeigt die App von Videos ein kleines Bild, auch dafür lädt sie nur den Anfang. Damit die Oberfläche das Bild behalten darf, nennt die Antwort der App sie als erlaubte Seite (`Access-Control-Allow-Origin`). Für jede andere Seite fehlt die Angabe, auch für `trunk serve` beim Entwickeln. Dort steht dann nur die Endung.

## Fertige Pakete

GitHub baut sie nach jeder Änderung an `main`, für Linux und Windows auch bei jedem Pull Request. Sie hängen 14 Tage lang unten auf der Seite des jeweiligen Laufs unter [Desktop-App](https://github.com/WRDoll770/EventPlanner/actions/workflows/desktop.yml). Zum Herunterladen musst du bei GitHub angemeldet sein.

Am Ende jedes Dateinamens steht der kurze Git-Commit, zum Beispiel `Event Planner_0.1.0_amd64_1a2b3c4.deb`. Dieselben Zeichen zeigt die App unten in der Seitenleiste neben der Version. So erkennst du, welcher Stand läuft.

Wie sich installierte Apps danach selbst aktualisieren, steht in [docs/APP-UPDATES.md](../../docs/APP-UPDATES.md).

Die Pakete sind nicht mit einem gekauften Zertifikat unterschrieben. macOS und Windows warnen darum beim ersten Start.

## Selbst bauen

Unter Linux brauchst du die [Systembibliotheken für Tauri](https://v2.tauri.app/start/prerequisites/#linux), unter Debian und Ubuntu `libwebkit2gtk-4.1-dev` und `librsvg2-dev`. Dazu kommen Node.js und Trunk, siehe [Website](../ep-web/README.md).

```sh
cd crates/ep-web && trunk build --release
cd ../ep-app && npx @tauri-apps/cli@2.13.1 build
```

Damit die App ihren Commit kennt, setz vorher `export EP_COMMIT=$(git rev-parse HEAD)`. Sonst zeigt sie „Commit unbekannt“. In die Dateinamen schreibt ihn danach `scripts/name-packages.sh "$EP_COMMIT" target/release/bundle` im Hauptordner.

Die Pakete liegen danach in `target/release/bundle`. Zum Entwickeln läuft `trunk serve` in `crates/ep-web` und daneben `npx @tauri-apps/cli@2.13.1 dev` in diesem Ordner.

## Prüfen

`cargo test --workspace` prüft die App ohne Fenster, auch mit einem echten Server auf dem eigenen Rechner, und braucht keine Systembibliotheken. Alles mit Fenster steckt hinter dem Feature `window`:

```sh
cargo clippy -p ep-app --features window --all-targets -- -D warnings
cargo test -p ep-app --features window
# Klickt sich durch die echte App. Vorher die Website bauen.
cargo run -p ep-app --features window,custom-protocol --example click_test
# Baut zwei Stände, installiert den alten und aktualisiert ihn. Dauert länger.
scripts/test-app-update.sh
```

## Aufbau

- `src/backend.rs` beantwortet alles, was die Oberfläche von der App braucht, und startet den Abgleich mit `ep-sync`. Das Anmelden steht in `src/backend/sign_in.rs`, was neben dem Abgleich läuft, in `src/backend/watching.rs`.
- Das Senden beim Teilen steht in `crates/ep-sync/src/client/temp_share.rs`. `src/direct_share.rs` bietet dieselben Dateien im lokalen Netz selbst an, mit den Seiten aus `ep-share-relay`.
- `src/entrance.rs` nimmt dabei auf einem Anschluss Browser und, verschlüsselt, andere Apps an.
- `src/receive.rs` empfängt: `receive/source.rs` spricht mit dem Absender, `receive/loading.rs` lädt und prüft, `receive/copies.rs` löscht fällige Kopien, `receive/record.rs` ist die Liste auf der Festplatte.
- `src/workspace.rs` liest und schreibt eine Datenbank mit `ep-store`. Jedes Konto hat eine eigene.
- `src/background.rs` teilt mit geschlossenem Fenster weiter und hält den Rechner wach.
- `src/browser_login.rs` wartet auf die Anmeldung im Browser und nimmt den Einmalcode entgegen.
- `src/server.rs` stellt Anfragen an den gewählten Server. Die Oberfläche selbst hat kein Netz.
- `src/pass.rs` holt den [Ausweis](../../docs/TEMPORAERER-SERVER.md) für die Zeit ohne Hauptserver.
- `src/media.rs` gibt Ton und Video in Teilen an den Player. `tauri.linux.conf.json` erlaubt der Oberfläche die Adresse dafür unter Linux.
- `src/download.rs` speichert Dateien vom Server im Ordner für Downloads.
- `src/offline_files.rs` hält die offline behaltenen Dateien aktuell und löscht, was nicht bleiben darf. `offline_files/loading.rs` lädt und prüft, `offline_files/folder.rs` ist der Ordner auf der Festplatte.
- `src/local_files.rs` speichert die Inhalte der Dateien, die ganz ohne Server entstehen, und räumt sie auf. `src/handed_files.rs` bringt sie nach dem Übernehmen eines Projekts ins Konto, `handed_files/upload.rs` lädt einen Inhalt hoch.
- `src/guest_shares.rs` nimmt am temporären Server an, was andere Geräte teilen, und gibt es über denselben Zugang weiter, siehe [Dateien kurz teilen](../../docs/TEMPORAERER-SERVER.md#dateien-kurz-teilen).
- `src/temp_server.rs` springt ohne Hauptserver ein oder sucht den PC, der das tut. `src/local_network.rs` ist die Suche dafür. In `src/temp_server/` stehen die Liste der Geräte (`desk.rs`), die Wartezeiten beim Ausfall (`main_server.rs`) und das Weiterleiten für andere (`helping.rs`).
- `src/temp_server/gateway.rs` reicht am festgelegten PC andere Geräte zum Hauptserver weiter, solange er selbst Internet hat. `src/detour.rs` legt auf dem Gerät auch alles außer dem Abgleich auf diesen Weg, siehe [Wenn der PC selbst Internet hat](../../docs/TEMPORAERER-SERVER.md#wenn-der-pc-selbst-internet-hat).
- `src/bridge.rs` bringt Geräte ohne Internet über ein anderes zum Hauptserver, siehe [Temporärer Server](../../docs/TEMPORAERER-SERVER.md#über-ein-anderes-gerät-zum-hauptserver). `src/traffic.rs` lässt dabei den Abgleich vor geteilten Dateien durch und zählt deren Bytes.
- `src/temp_server/browser_way.rs` macht dasselbe für Browser, siehe [Browser ohne Internet](../../docs/TEMPORAERER-SERVER.md#browser-ohne-internet).
- `src/lan_website.rs` gibt als temporärer Server die Website an Browser im lokalen Netz und lässt sie erst nach einer Entscheidung am PC mitlesen. `src/lan_projects.rs` bestimmt, was sie sehen.
- `src/saved.rs` merkt sich Server und Anmeldung.
- `src/notification.rs` zeigt Benachrichtigungen des Betriebssystems und meldet, ob jemand sie anklickt. Unter Windows und macOS erscheinen sie nur in der installierten App unter ihrem Namen.
- `src/app_update.rs` holt Updates vom Server, `src/window/update.rs` prüft und installiert sie.
- `src/window.rs` öffnet das Fenster und verbindet es mit dem Speicher. `src/window/crash.rs` lädt die Oberfläche unter Linux und macOS neu, wenn der Prozess abstürzt, der sie zeichnet.
- `capabilities/main.json` legt fest, was die Oberfläche darf: laden, speichern, über die App mit dem gewählten Server arbeiten, dessen Anmeldung im Browser öffnen, ausgewählte Dateien teilen, geteilte Dateien in einen ausgewählten Ordner laden, Dateien vom Server bei den Downloads speichern, Dateien offline behalten, ohne Server auf diesem Rechner ablegen und später ins Konto übernehmen, benachrichtigen und unterschriebene Updates vom Server installieren. Das Cookie der Anmeldung bekommt sie nie. Eine neue Funktion muss dort und in `build.rs` stehen.
- Sprachnachrichten aufnehmen hängt vom System ab. `Info.plist` und `Entitlements.plist` erlauben es unter macOS, nachdem die Person gefragt wurde. Unter Linux fehlt es je nach WebKitGTK, dann sagt die App das.
- `tauri.conf.json` verbietet der Oberfläche fremde Skripte und Zugriffe aufs Netz.

## Wo die Daten liegen

| System | Ordner |
| --- | --- |
| macOS | `~/Library/Application Support/io.github.wrdoll770.eventplanner` |
| Windows | `%LOCALAPPDATA%\io.github.wrdoll770.eventplanner` |
| Linux | `~/.local/share/io.github.wrdoll770.eventplanner` |

| Datei | Inhalt |
| --- | --- |
| `event-planner.db` | Alles, was ohne Server entstanden ist, außer den Inhalten von Dateien |
| `dateien-ohne-server/` | Die Inhalte dieser Dateien, benannt nach ihrer Prüfsumme. Geschützt wie `verbindung.json` |
| `uebernahme.json` | Welche dieser Dateien noch in ein Konto sollen und welche schon dort sind |
| `event-planner-<Konto>.db` | Die Daten eines Kontos und der geheime Schlüssel dieses Geräts |
| `verbindung.json` | Gewählter Server, beide Hauptserver, falls es zwei gibt, Konto und Cookie der Anmeldung. Unter macOS und Linux darf nur dein Benutzerkonto sie lesen, unter Windows schützt sie der Ordner deines Benutzers. |
| `empfangen.json` | Was die App empfängt und wann sie es löscht. Solange eine Datei lädt, stehen dort auch ihr Link und der Zugang nach einem Passwort. Geschützt wie `verbindung.json` |
| `offline-<Konto>/` | Die offline behaltenen Dateien, benannt nach ihrer Prüfsumme, und in `dateien.json`, welche es sind. Unfertige enden auf `.teil`. Geschützt wie `verbindung.json` |
| Speicher des Fensters | 3D-Modelle sowie Dateien aus Chat und Projekten, die noch nicht beim Server sind. Wo er liegt, bestimmt das System, unter macOS zum Beispiel in `~/Library/WebKit`. Beim Schließen wartet die App bis zu 10 Sekunden, bis dort alles gespeichert ist. |
| `geraet.json` | Kennung des Rechners für das Arbeiten ohne Server |
| `lokale-geraete-….json` | Nur am [temporären Server](../../docs/TEMPORAERER-SERVER.md): welche Geräte dieser PC angenommen, abgelehnt oder gesperrt hat |

Der Name des Ordners darf sich nicht mehr ändern, sonst findet die App vorhandene Daten nicht.
