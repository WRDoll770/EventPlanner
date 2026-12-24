# Server betreiben

> **Stand:** Der Server liefert die Website aus. Einrichten, Anmelden (auch über Keycloak) und Abmelden gehen dort. Die Website arbeitet auch offline und gleicht sich danach von selbst mit dem Server ab. Projekte lassen sich als [Kalender](KALENDER.md) einbinden.

## Starten

Du brauchst Git und [Docker](https://docs.docker.com/get-started/get-docker/) mit Compose ab Version 2.

```sh
git clone https://github.com/WRDoll770/EventPlanner.git
cd EventPlanner
EP_COMMIT=$(git rev-parse HEAD) docker compose up --detach --wait
```

Der erste Start dauert einige Minuten, weil Docker den Server und die Website baut. Danach zeigt diese Adresse „bereit“:

```sh
curl http://localhost:8080/health
```

| Aufgabe | Befehl |
| --- | --- |
| Protokoll ansehen | `docker compose logs --follow` |
| Beenden | `docker compose down` |
| Neue Version holen | `git pull`, danach `EP_COMMIT=$(git rev-parse HEAD) docker compose up --build --detach` |

Nach einem Neustart des Rechners startet der Server von selbst wieder, außer du hast ihn beendet.

### Welcher Stand läuft?

`EP_COMMIT` sagt Docker beim Bauen, aus welchem Git-Commit Server und Website entstehen. Ohne diese Angabe klappt der Bau auch, dann heißt es „Commit unbekannt“. Baust du ohne Compose, gib ihn so mit:

```sh
docker build --build-arg EP_COMMIT=$(git rev-parse HEAD) --tag event-planner-server .
```

Der Server nennt Version und Commit bei jedem Start im Protokoll. App und Website zeigen unten in der Seitenleiste ihre eigene Version. Ein Klick darauf zeigt daneben die Version des verbundenen Servers und kopiert beides für Fehlerberichte.

Damit sich auch die Desktop-Apps von diesem Server aktualisieren, brauchst du ihre Pakete, siehe [APP-UPDATES.md](APP-UPDATES.md).

Der Server nennt seine Version nur Angemeldeten. Die Dateien der Website kann aber jeder laden, der die Adresse erreicht, und in ihnen steht der Commit der Website.

## Einrichten

Soll der Server der zweite zu einem vorhandenen werden, wähl auf der Seite „Server einrichten“ stattdessen „Als zweiten Server verwenden“, siehe [ZWEITER-SERVER.md](ZWEITER-SERVER.md#verbinden).

Beim ersten Start legst du den einen lokalen Admin an. Dafür brauchst du den Einmalcode aus dem Protokoll. So kann niemand Fremdes einen frisch gestarteten Server übernehmen.

```sh
docker compose logs | grep Einmalcode
```

Solange der Server nicht eingerichtet ist, entsteht bei jedem Start ein neuer Code. Es gilt immer der letzte.

Öffne dann <http://localhost:8080> im Browser und gib Code, Name und Passwort ein.

Danach ist die Einrichtung dauerhaft geschlossen. Was bei einem vergessenen Passwort hilft, steht unter [Passwort vergessen](#passwort-vergessen).

## Konten und Anmeldung

Alle Adressen nehmen JSON an und lehnen unbekannte Angaben ab. Fehler kommen als `{"error": "…"}` mit einem Text für die Person.

| Anfrage | Angaben | Wer | Wirkung |
| --- | --- | --- | --- |
| `GET /api/server` | | alle | zeigt, ob der Server eingerichtet ist, ob es die Anmeldung über Keycloak gibt und unter welcher Adresse |
| `POST /api/setup` | `code`, `name`, `password` | wer den Code hat | legt den lokalen Admin an, nur einmal |
| `POST /api/session` | `name`, `password` | alle | meldet an und setzt das Cookie |
| `GET /api/session` | | Angemeldete | zeigt Kennung, Name, Einzelrechte, ob die Person Admin ist und ob ihr Konto hier ein Passwort hat (`is_local`) und ob sie noch ein eigenes setzen muss (`needs_new_password`). `projects` nennt je Projekt mit eigenen Rechten, ob sie dort Owner ist (`is_owner`) und was sie dort darf (`permissions`) |
| `DELETE /api/session` | | alle | meldet dieses Gerät ab |
| `POST /api/session/handover` | | Angemeldete | liefert einen Einmalcode (`code`), mit dem die Website ihre Anmeldung zum anderen Hauptserver mitnimmt |
| `POST /api/session/handover/accept` | `code` | alle | löst ihn einmal und höchstens 60 Sekunden lang ein und setzt das Cookie derselben Sitzung |
| `PUT /api/password` | `current_password`, `new_password` | Angemeldete | ändert das eigene Passwort und meldet alle anderen Geräte ab |
| `GET /api/version` | | Angemeldete | zeigt Version und Commit des Servers (`version`, `commit`). `commit` ist `null`, wenn er beim Bauen nicht bekannt war |
| `GET /api/app-update` | | Angemeldete | zeigt das [Update der Desktop-App](APP-UPDATES.md), das der Server anbietet |
| `GET /api/people` | | Angemeldete | zeigt Kennung und Namen aller Konten und ob sie gesperrt (`is_blocked`) oder gelöscht (`is_deleted`) sind, aber keine Rechte |
| `POST /api/accounts` | `name`, `password`, auf Wunsch `is_temporary` | Admin | legt ein Konto ohne Rechte an |
| `GET /api/accounts` | | Admin | zeigt alle Konten, siehe [Nutzer verwalten](#nutzer-verwalten) |
| `PUT /api/accounts/permission` | `account`, `permission`, `enabled` | Admin | schaltet ein einzelnes Recht |
| `PUT /api/accounts/blocked` | `account`, `blocked` | Admin | sperrt oder entsperrt ein lokales Konto |
| `DELETE /api/accounts/<Kennung>` | | Admin | löscht ein Konto, aber nie das eigene oder das des lokalen Admins |
| `GET /api/accounts/permission-log` | `?before=…` | Admin | zeigt, wer wann welches Recht geändert hat |
| `PUT /api/accounts/password` | `name`, `new_password`, auf Wunsch `is_temporary` | Admin | setzt das Passwort eines anderen lokalen Kontos neu und meldet alle seine Geräte ab |
| `/api/projects/<Kennung>/access` und darunter | siehe [Rechte in einem Projekt](#rechte-in-einem-projekt) | Owner des Projekts und Admins | verwaltet Owner, Rollen und Rechte in einem Projekt |
| `GET /api/oidc/login` | | alle, im Browser | leitet zur Anmeldung bei Keycloak weiter |
| `GET /api/oidc/callback` | kommen von Keycloak | alle, im Browser | meldet an, setzt das Cookie und leitet zur Startseite |
| `GET /api/oidc/app-login` | `?port=…&state=…&challenge=…` | alle, im Browser | wie `login`, aber für die [Desktop-App](#desktop-app-und-keycloak): Danach geht der Browser mit einem Einmalcode zu `127.0.0.1` |
| `POST /api/oidc/app-session` | `code`, `secret` | wer beides hat | tauscht den Einmalcode gegen eine Sitzung und setzt das Cookie |
| `GET /api/sync` | WebSocket, siehe [ABGLEICH.md](ABGLEICH.md) | Angemeldete | gleicht Änderungen mit einem Gerät ab |
| `/api/oidc/settings` und darunter | siehe [Keycloak](#anmeldung-über-keycloak) | nur der lokale Admin | stellt die Anmeldung über Keycloak ein |
| `GET /api/files/shares` | `?project=…&entry=…` | wer die Datei oder den Ordner sieht | zeigt, für wen er freigegeben ist, siehe [Dateien freigeben](#dateien-freigeben) |
| `PUT /api/files/shares` | `project`, `entry`, `account`, `enabled` | wer sie sieht und „Dateien schreiben“ hat, Admins immer | gibt für ein Konto frei oder nimmt es zurück |
| `GET /api/files/links` | `?project=…&entry=…` | wer die Datei oder den Ordner sieht | zeigt die [Links nach außen](#links-nach-außen) dorthin |
| `POST /api/files/links` | `project`, `entry`, auf Wunsch `password` oder `needs_sign_in`, `expires_at` | wer sie freigeben und herunterladen darf | legt einen Link an |
| `DELETE /api/files/links/<Kennung>` | | wer sie freigeben und herunterladen darf | nimmt einen Link zurück |
| `GET /f/<Geheimnis>` | | alle mit dem Link | zeigt die Datei oder den Ordner |
| `POST /f/<Geheimnis>` | Formular mit `password` | alle mit dem Link | prüft das Passwort und setzt dafür ein Cookie |
| `GET /f/<Geheimnis>/<Kennung>` | auf Wunsch `?show=true`, `Range` und `If-Range` | alle mit dem Link | lädt eine Datei oder öffnet einen Ordner darin. Mit `show` [zeigt](#vorschau) der Browser die Datei |
| `POST /api/files/upload` | `hash`, `size` | „Projekte schreiben“ oder ein Recht, Dateien, Nachrichten, Plugins oder die GDTF-Ablage zu schreiben, Admins immer | beginnt das [Hochladen](#dateien-hoch--und-herunterladen) oder sagt, wo es weitergeht |
| `PUT /api/files/upload` | `?hash=…&size=…&offset=…&checksum=…`, dazu die Bytes | „Projekte schreiben“ oder ein Recht, Dateien, Nachrichten, Plugins oder die GDTF-Ablage zu schreiben, Admins immer | lädt den nächsten Teil hoch |
| `GET /api/files/content` | `?project=…&entry=…`, auf Wunsch `&show=true` | wer die Datei sieht und „Dateien herunterladen“ hat | lädt die geltende Fassung herunter, auch in Teilen. Mit `version` ist es [eine bestimmte](#dateien-hoch--und-herunterladen). Mit `show` genügt es bei Bildern, Videos, Tonaufnahmen, PDF und Texten, die Datei zu sehen |
| `/api/lan-files/…` | Beweis des Geräteschlüssels | Desktop-Apps, die Inhalte nur der festgelegte PC | gibt Dateien für den [temporären Server](TEMPORAERER-SERVER.md#dateien-im-projekt-über-den-pc) verschlüsselt und mit einer Liste je Gerät heraus |
| `GET /api/chat/content` | `?message=…&attachment=…`, auf Wunsch `&show=true` | wer die Nachricht lesen darf und „Dateien herunterladen“ hat | lädt eine Datei aus dem Chat, gezählt ab 0. Mit `show` genügt es bei Bildern, Videos und Tonaufnahmen, die Nachricht lesen zu dürfen |
| `GET /api/models/content` | `?project=…&hash=…` | „Projekte lesen“ in diesem Projekt | lädt das [3D-Modell](#dateien-hoch--und-herunterladen) eines Projekts, auch in Teilen |
| `GET /api/gdtf/content` | `?file=…` | wer „GDTF-Ablage lesen“ und „Dateien herunterladen“ hat | lädt eine Datei der [GDTF-Ablage](ARCHITEKTUR.md#gdtf-ablage) herunter, auch in Teilen |
| `GET /api/plugins/content` | `?plugin=…&version=…`, auf Wunsch `&file=…` | wer „Plugins lesen“ und „Dateien herunterladen“ hat | lädt alle Dateien einer Version eines [Plugins](ARCHITEKTUR.md#plugin-share) als ZIP-Archiv herunter. Mit `file` ist es eine einzelne, gezählt ab 0, auch in Teilen. `version` ist die Kennung der Änderung, aus der die Version stammt |
| `GET /api/plugins/image` | `?plugin=…&image=…` | wer „Plugins lesen“ hat | zeigt ein Bild von der Seite des Plugins. `image` ist seine Prüfsumme |
| `PUT /api/chat/state` | auf Wunsch `known` und `state` mit `read` und `muted` | Angemeldete, nur für sich selbst | gleicht zwischen den eigenen Geräten ab, was gelesen und was stumm ist. Mit `state` ergänzt das Gerät eigene Angaben, `known` ist die Version, die es schon hat |
| `GET /api/push` | | Angemeldete | zeigt für den eigenen Browser, ob [Benachrichtigungen bei geschlossener Website](#benachrichtigungen-bei-geschlossener-website) erlaubt (`allowed`) und eingetragen (`endpoint`) sind, dazu den öffentlichen Schlüssel (`key`) |
| `PUT /api/push` | `endpoint` | Angemeldete | trägt den eigenen Browser mit seiner Adresse beim Push-Dienst ein |
| `DELETE /api/push` | | Angemeldete | trägt den eigenen Browser wieder aus |
| `POST /api/push/test` | | Angemeldete | weckt zum Test den eigenen Browser und nennt die Antwort des Push-Dienstes (`answer`): `accepted`, `refused` mit `status` und `reason` oder `unreachable` |
| `PUT /api/push/allowed` | `allowed` | Admin | erlaubt es für den ganzen Server oder beendet es für alle |
| `GET /api/backups` | | Admin | zeigt, ob es gute [Backups](backup.md) gibt und woran das letzte gescheitert ist |
| `GET /api/backups/drive` | | Admin | zeigt, wie es um [Google Drive](backup.md#in-google-drive) steht. Das Client-Secret steht nie in der Antwort |
| `PUT /api/backups/drive/client`, `…/plan`, `…/paused` | siehe `backup/drive/api.rs` | Admin | speichert den Zugang aus der Google Cloud, Zeiten und Anzahl oder hält das Hochladen an |
| `POST /api/backups/drive/upload`, `…/disconnect` | | Admin | lädt das neueste Backup gleich hoch oder trennt Google Drive |
| `GET /api/backups/drive/connect` | | Admin, im Browser | leitet zu Google weiter |
| `GET /api/backups/drive/callback` | kommt von Google | nur der Browser, der `connect` geöffnet hat | speichert die Verbindung und leitet zur Seite „Backups“ |
| `POST /api/app-passwords` | `label` | Angemeldete | legt ein App-Passwort für den [Kalender](KALENDER.md) an |
| `GET /api/app-passwords` | | Angemeldete | zeigt die eigenen App-Passwörter, aber nicht das Passwort selbst |
| `DELETE /api/app-passwords/<Benutzername>` | | Angemeldete | widerruft ein eigenes App-Passwort |
| `GET /api/calendar-link` | | Angemeldete | zeigt, seit wann es den eigenen [Link zum Abonnieren](KALENDER.md#über-einen-link-abonnieren) gibt, aber nicht den Link selbst |
| `POST /api/calendar-link` | | Angemeldete | legt ihn an oder erneuert ihn und nennt ihn dieses eine Mal |
| `DELETE /api/calendar-link` | | Angemeldete | schaltet ihn ab |
| `GET /calendar/<Geheimnis>.ics` | | alle mit dem Link | liefert den Kalender |
| `GET /api/temp-shares` | WebSocket, siehe [Tempshare](#tempshare) | Angemeldete mit „Kurz teilen“ | meldet ein Gerät an, das Dateien kurz weitergibt |
| `GET /s/<Geheimnis>` | mit `Accept: application/json` als JSON | alle mit dem Link | zeigt die geteilten Dateien |
| `POST /s/<Geheimnis>` | Formular mit `password` | alle mit dem Link | prüft das Passwort und setzt dafür ein Cookie |
| `GET /s/<Geheimnis>/<Nummer>` | auf Wunsch `?show=true`, `Range` und `If-Range` | alle mit dem Link | lädt eine Datei, gezählt ab 0. Mit `show` [zeigt](#vorschau) der Browser sie |
| `GET /s/<Geheimnis>/<Nummer>/checksum` | `start`, `length` bis 256 MiB | alle mit dem Link | nennt die Prüfsumme (`blake3`) dieses Teils. Das Originalgerät berechnet sie |
| `GET /api/local-address` | | Admin | zeigt die [Adresse im lokalen Netz](#adresse-im-lokalen-netz), ohne Eintrag `null` |
| `PUT /api/local-address` | `address` | Admin | trägt sie ein oder ersetzt sie |
| `DELETE /api/local-address` | | Admin | entfernt sie |
| `GET /api/main-servers` | | Admin | zeigt beide Hauptserver und den Stand der Kopie, siehe [ZWEITER-SERVER.md](ZWEITER-SERVER.md) |
| `POST /api/main-servers/second` | `address`, `code`, `own_address` | Admin | verbindet einen neuen Server als Server 2 |
| `POST /api/main-servers/requests`, auch `/accept` und `/decline`, `POST /api/setup/second` | | siehe dort | ein neuer Server [bittet darum, Server 2 zu werden](ZWEITER-SERVER.md#verbinden) |
| `DELETE /api/main-servers/second` | | Admin, auf Server 1 | [trennt Server 2](ZWEITER-SERVER.md#trennen) |
| `POST /api/main-servers/second/reconnect` | `address` | Admin | findet Server 2 [nach einem alten Backup](ZWEITER-SERVER.md#nach-einem-backup-aus-der-zeit-vor-dem-verbinden) wieder |
| `POST /api/main-servers/swap` | | Admin, auf Server 1 | [tauscht die Rollen](ZWEITER-SERVER.md#rollen-ändern) |
| `POST /api/main-servers/promote` | | Admin, auf Server 2 | macht Server 2 zu Server 1, wenn dieser verloren ist |
| `GET /api/peer` | WebSocket | der andere Hauptserver | überträgt die Kopie an Server 2 |

- Passwörter haben 12 bis 256 Zeichen. Bei Namen zählt die Groß- und Kleinschreibung nicht.
- Nach 5 Fehlversuchen wartet ein Name 5 Sekunden, danach immer länger, höchstens 60. Der Server antwortet dann mit `429`. Wer schon angemeldet ist, merkt davon nichts.
- Mit einem lokalen Konto bleibt ein Gerät angemeldet, bis es sich 14 Tage lang nicht gemeldet hat.
- Die Website führt nur ihre eigenen Skripte aus und lädt nichts von fremden Adressen nach (`Content-Security-Policy`, siehe `crates/ep-web-policy`). Verbinden darf sie sich außer mit ihrem Server nur verschlüsselt, weil sie beim Ausfall zum zweiten Hauptserver wechselt. Ein Proxy davor darf diese Angabe nicht ändern und keine Skripte in die Seite einfügen. Safari versteht sie ab Version 16.
- Das Cookie überträgt der Browser nur verschlüsselt oder an `localhost`. Von anderen Geräten aus geht die Anmeldung im Browser deshalb nur über HTTPS.
- Keine Adresse macht ein Konto zum Admin.
- Solange Server 2 für Server 1 [einspringt](ZWEITER-SERVER.md#weiterleiten-und-einspringen), geht dort alles, was nur liest, dazu Anmelden, Abmelden, Abgleichen und Sperren. Der Rest antwortet mit `503`.

### Benachrichtigungen bei geschlossener Website

Wer es auf der Seite „Chat“ einschaltet, erfährt auch bei geschlossener Website von neuen Nachrichten. Ein geschlossener Browser ist nur über den Push-Dienst seines Herstellers erreichbar. Der Server braucht dafür Verbindungen über HTTPS (Port 443) nach außen zu:

| Browser | Adresse |
| --- | --- |
| Chrome und die meisten unter Android | `fcm.googleapis.com` |
| Firefox | `*.push.services.mozilla.com` |
| Safari, iPhone und iPad | `*.push.apple.com` |
| Edge | `*.notify.windows.com` |

- An andere Adressen schickt der Server nichts und nimmt sie auch nicht an. Weiterleitungen folgt er nicht.
- Die Anfrage hat keinen Inhalt. Der Dienst erfährt, wann er welches Gerät wecken soll und von welchem Server das kommt, aber weder Text noch Namen noch Projekt. Auf dem Gerät steht „Neue Nachricht“.
- Der Server wartet drei Sekunden. Was die Person bis dahin auf einem anderen Gerät gelesen hat, löst nichts aus, genauso wenig ein stummer Chat oder einer, den die Person nicht lesen darf.
- Es endet mit der Anmeldung: nach dem Abmelden, Sperren oder Löschen des Kontos und wenn die Person den Event Planner 14 Tage lang nicht geöffnet hat. Kennt der Dienst ein Gerät nicht mehr, löscht der Server es.
- Kommt nichts an, hilft „Testnachricht schicken“ auf der Seite „Chat“. Der Server weckt damit nur das Gerät, das für diese Anmeldung eingetragen ist, höchstens alle fünf Sekunden. Die Seite zeigt, ob der Dienst angenommen oder abgelehnt hat, ob er nicht erreichbar war und ob die Testnachricht angekommen ist. Den Grund einer Ablehnung schreibt der Server auch ins Protokoll, ohne die Adresse des Geräts.
- Ein Admin schaltet es auf der Seite „Chat“ für den ganzen Server ab. Danach muss es jede Person selbst wieder einschalten.
- Der Server weist sich mit einem eigenen Schlüssel aus. Er entsteht beim ersten Gebrauch, ist geheim und liegt in der Datenbank, also auch in Backups und auf Server 2. Springt Server 2 ein, schickt er weiter.
- Ohne Internet am Server oder am Gerät geht es nicht. Dann meldet sich nur die geöffnete Website.

### Nutzer verwalten

`GET /api/accounts` liefert alle Konten nach Namen sortiert:

```json
[
  {
    "id": "0123456789abcdef0123456789abcdef",
    "name": "Alex",
    "is_admin": false,
    "permissions": ["edit_projects"],
    "is_local": true,
    "is_blocked": false
  }
]
```

Diese Kennung gehört bei den anderen Anfragen in `account`. Es gibt 22 Rechte. Lesen und Schreiben sind überall getrennt, siehe [Rechte](ARCHITEKTUR.md#rechte):

| `permission` | Recht |
| --- | --- |
| `read_projects`, `edit_projects` | Projekte lesen, Projekte schreiben |
| `read_files`, `write_files` | Dateien lesen, Dateien schreiben |
| `view_all_files` | Alle Dateien lesen, auch nicht freigegebene. Gilt nur zusammen mit `read_files` |
| `download_files` | Dateien herunterladen, auch aus dem Chat |
| `read_material`, `edit_material` | Material lesen, Material schreiben |
| `read_wiki`, `edit_wiki` | Wiki lesen, Wiki schreiben |
| `read_chat`, `write_chat` | Projekt-Chat lesen, Projekt-Chat schreiben |
| `read_direct`, `write_direct` | Direktnachrichten lesen, Direktnachrichten schreiben |
| `read_gdtf`, `write_gdtf` | GDTF-Ablage lesen, GDTF-Ablage schreiben, also hochladen und wiederherstellen |
| `delete_gdtf` | GDTF-Dateien löschen, auch eigene |
| `read_plugins`, `write_plugins` | Plugins lesen, Plugins schreiben, also anlegen, ändern, Versionen hochladen und Gelöschtes zurückholen |
| `delete_plugins` | Plugins und einzelne Versionen löschen, auch eigene |
| `resolve_conflicts` | Konflikte entscheiden |
| `share_temporarily` | Kurz teilen: Dateien als [Tempshare](ARCHITEKTUR.md#tempshare) weitergeben |

- **Am Anfang** sind bei einem neuen Konto alle Rechte aus. Die Person sieht dann noch nichts.
- **Update von einer Version mit sieben Rechten:** Vorhandene Konten dürfen danach genau dasselbe wie vorher. Sie bekommen alle Rechte zum Lesen und Herunterladen. Wer „Projekte bearbeiten“ hatte, darf auch Dateien schreiben, wer „Chatten“ hatte, auch Direktnachrichten.
- **Ein temporäres Passwort** (`is_temporary: true`) muss die Person nach der Anmeldung durch ein anderes ersetzen. Vorher lehnt der Server mit `403` alles ab, außer `GET /api/session`, `PUT /api/password` und dem Abmelden. Das gilt beim Anlegen und beim Zurücksetzen.
- **Rechte gelten sofort**, auch auf Geräten, die gerade verbunden sind. Änderungen, die ein Gerät ohne Verbindung gemacht hat, prüft der Server erst beim Abgleich. Fehlt das Recht dann, lehnt er sie ab.
- **Admins** dürfen auch ohne Einzelrechte alles. `is_admin` lässt sich nur ansehen, nicht ändern.
- **Eine Sperre** meldet alle Geräte des Kontos ab und trennt sie sofort. Rechte und Daten bleiben erhalten. Nach dem Entsperren muss sich die Person neu anmelden. Der lokale Admin lässt sich nicht sperren. App-Passwörter und Link für den Kalender gelten währenddessen auch nicht. Konten aus Keycloak sperrst du in Keycloak.
- **Gelöschte Konten** werden überall abgemeldet und verlieren Anmeldung, Rechte, Dateifreigaben, App-Passwörter und den Kalender-Link. Ihre Einträge bleiben, im Verlauf und im Protokoll auch der Name. Der Name ist danach wieder frei. Was ein Gerät noch nicht abgeglichen hat, nimmt der Server nicht mehr an. Rückgängig machen lässt sich das nicht. Wer sich über Keycloak anmeldet, muss auch dort gelöscht oder gesperrt werden, sonst entsteht bei der nächsten Anmeldung wieder ein Konto ohne Rechte.
- **Das Protokoll** zeigt die neuesten 100 Änderungen zuerst. Ältere kommen mit `?before=` und der kleinsten `number` der letzten Antwort. `changed_at` zählt Millisekunden seit 1970. Sperren stehen nicht darin.

## Rechte in einem Projekt

Die Seite „Zugriff“ in jedem Projekt nutzt diese Anfragen. Erlaubt sind sie Admins und den Ownern dieses Projekts, sonst antwortet der Server mit `403`. Alle Adressen beginnen mit `/api/projects/<Kennung>/access`:

| Anfrage | Angaben | Wirkung |
| --- | --- | --- |
| `GET` | | zeigt Rollen und alle Konten mit Eintrag und geltenden Rechten |
| `GET /log` | `?before=…` | zeigt, wer wann was daran geändert hat |
| `POST /roles` | `name` | legt eine Rolle ohne Rechte an und liefert ihre Kennung (`id`) |
| `PUT /roles/<Rolle>` | `name` | benennt sie um |
| `DELETE /roles/<Rolle>` | | löscht sie, wenn niemand sie hat |
| `PUT /roles/<Rolle>/permission` | `permission`, `enabled` | schaltet ein Recht der Rolle |
| `PUT /people/<Konto>/role` | `role`, auch `null` | gibt der Person eine Rolle. Mit `null` hat sie keine mehr. Was einzeln eingestellt ist, bleibt |
| `PUT /people/<Konto>/permission` | `permission`, `enabled`, auch `null` | erlaubt oder verbietet ein einzelnes Recht. Mit `null` gilt wieder, was sie allgemein und mit ihrer Rolle darf |
| `DELETE /people/<Konto>` | | löscht den Eintrag. Danach gelten nur die allgemeinen Rechte |
| `PUT /people/<Konto>/owner` | `enabled` | ernennt oder entfernt einen Owner, **nur Admins** |

- **Diese Rechte gibt es je Projekt:** `read_projects`, `edit_projects`, `read_files`, `view_all_files`, `write_files`, `download_files`, `read_chat`, `write_chat` und `resolve_conflicts`. Alle anderen gelten für den ganzen Server, und nur Admins vergeben sie.
- **Allgemeine Rechte gelten auch in jedem Projekt.** Die Rolle (`role`) und einzeln erlaubte Rechte (`granted`) kommen dazu. Was dort ausdrücklich verboten ist (`revoked`), darf die Person in diesem Projekt nicht, egal woher sie es sonst hätte. Ändert ein Admin die allgemeinen Rechte (`general`), wirkt das sofort in allen Projekten.
- **Beim Update auf diese Regel** darf jede Person danach genau dasselbe wie davor. Bis dahin ersetzte ein Eintrag die allgemeinen Rechte. Was jemand allgemein durfte, im Projekt aber nicht, steht deshalb nach dem Update dort als Verbot.
- **Owner** wird, wer ein Projekt anlegt und „Projekte lesen“ hat. Projekte von vor diesem Update haben keinen, bis ein Admin jemanden ernennt. Am Zugriff der Konten ändert das Update nichts.
- **Alles gilt sofort**, auch auf verbundenen Geräten. Wer ein Projekt nicht mehr lesen darf, verliert es beim nächsten Abgleich vom Gerät.
- **Das Protokoll** nennt zu jeder Änderung an Ownern, Rollen und Einträgen, wer sie wann gemacht hat und was davor und danach galt. Auch das Anlegen eines Projekts und das Löschen eines Kontos stehen darin, wenn sich dadurch etwas am Zugriff ändert. Was der Server ablehnt oder was nichts bewirkt, steht nicht darin. Rollen und Personen behalten dort ihren Namen, auch wenn es sie nicht mehr gibt. Es beginnt mit dem Update, das es eingeführt hat.
- `GET /log` liefert die neuesten 100 Einträge in `entries`. Ist `has_more` wahr, kommen ältere mit `?before=` und der kleinsten `number` der letzten Antwort. `account` ist `null`, wenn es um eine Rolle geht. `before` und `after` haben dann `name` und `permissions` und sind `null`, wenn es die Rolle da nicht gab. Bei einer Person haben sie `is_owner` und `entry`, bei `null` galten nur die allgemeinen Rechte. Ist `replaced_general` wahr, stammt die Zeile von vor diesem Update, und der Eintrag ersetzte die allgemeinen Rechte. `changed_at` zählt Millisekunden seit 1970.

## Dateien hoch- und herunterladen

Der Chat und die Seite „Dateien“ in jedem Projekt nutzen das. Jede Datei geht in Teilen zum Server, jeder Teil höchstens 8 MiB groß. So passt jede Anfrage auch durch Dienste wie Cloudflare, die nur 100 MB auf einmal erlauben.

**Hochladen:**

1. Die App berechnet die BLAKE3-Prüfsumme der ganzen Datei und schickt sie mit der Größe in Bytes an `POST /api/files/upload`.
2. Der Server antwortet mit einem von drei Zuständen:

   | Antwort | Was die App tut |
   | --- | --- |
   | `{"state": "receiving", "received": 8388608, "max_part": 8388608}` | den nächsten Teil ab Byte `received` senden, höchstens `max_part` Bytes |
   | `{"state": "checking"}` | alles ist da, der Server prüft noch die ganze Datei. Schritt 1 wiederholen. Die Antwort kommt, sobald er fertig ist, spätestens nach 20 Sekunden |
   | `{"state": "complete"}` | weiter mit Schritt 4 |

3. Jeder Teil geht mit `PUT` an dieselbe Adresse. `hash` und `size` bleiben gleich, `offset` ist die Stelle in der Datei und `checksum` die BLAKE3-Prüfsumme dieses Teils. Die Antwort sieht aus wie in Schritt 2.
4. Erst jetzt trägt die App die Datei oder ihre neue Fassung in den Verlauf ein. Ohne den fertigen Inhalt lehnt der Server den Eintrag [endgültig ab](ABGLEICH.md#ablehnungen).

Nach einem Abbruch, einem Neustart oder der Antwort `409` beginnt die App wieder bei Schritt 1. Was schon angekommen ist, bleibt sieben Tage liegen, auch wenn die Person auf einem anderen Gerät weitermacht. Auf einer schlechten Leitung sind kleinere Teile besser, denn verloren geht höchstens der letzte.

| Status | Bedeutung |
| --- | --- |
| `403` | Es fehlt jedes Recht, Projekte, Dateien, Nachrichten, Plugins oder die GDTF-Ablage zu schreiben. Eins davon genügt zum Hochladen, auch nur in einem Projekt. |
| `409` | Der Teil passt nicht an diese Stelle, oder dieselbe Datei wird gerade schon übertragen. |
| `413` | Die Datei oder der Teil ist zu groß. |
| `422` | Der Teil oder die ganze Datei kam beschädigt an. Beim Teil genügt es, ihn noch einmal zu senden. |
| `507` | Der Speicher ist voll. |

**Wer darf einen Inhalt verwenden?** Wer ihn in den letzten sieben Tagen selbst hochgeladen hat, ihn in einer anderen Datei im selben Projekt sieht oder eine Datei in einem anderen Projekt herunterladen darf, die für ihn sichtbar ist. Für eine Nachricht oder ein 3D-Modell muss er die Datei immer herunterladen dürfen. Ein 3D-Modell, das jemand einem Projekt gegeben hat, darf verwenden, wer dieses Projekt sieht. Die Prüfsumme allein genügt nicht. Liegt ein Inhalt schon auf dem Server, ohne dass die Person ihn sehen darf, erfährt sie das nicht und lädt ihn ganz normal hoch. Gespeichert wird er trotzdem nur einmal.

**Herunterladen:** Der Server prüft den Zugriff bei jeder Anfrage. Mit `Range` und `If-Range` geht ein abgebrochener Download weiter. Gibt es inzwischen eine neue Fassung, beginnt er von vorn. Endet der Zugriff während einer laufenden Übertragung, läuft diese noch zu Ende. Der Browser speichert die Datei immer und zeigt sie nie an, auch keine HTML- oder SVG-Datei. Ein Skript darin hätte sonst die Rechte der angemeldeten Person.

**Ansehen:** Zum Anzeigen hängt die App `&show=true` an. Dann genügt es, die Datei zu sehen, „Dateien herunterladen“ ist nicht nötig. Das gilt nur für Bilder, Videos, Tonaufnahmen, PDF und Texte, die der Event Planner selbst zeigt. Der Server prüft dafür Endung und Anfang des Inhalts, ein umbenanntes Archiv gibt er nicht heraus. Für alles andere gelten dieselben Regeln wie beim Herunterladen. Welche Endungen das sind, steht in `preview.rs` in `ep-core`. Das geht auch zusammen mit `version`.

**Eine bestimmte Fassung:** Mit `&version=…` kommt die Fassung aus dieser Änderung, zum Beispiel vor einer Entscheidung über zwei Fassungen. Die Kennung der Änderung kennt die App aus dem Verlauf, siehe `FileVersion::all`. Der Dateiname nennt Person und Zeitpunkt: `Plan (Kim, 2026-12-22 15.03.09).pdf`. Mit `&zone=Europe/Berlin` steht dort die Uhrzeit dieser Zeitzone, sonst UTC mit dem Zusatz „UTC“. Das geht auch bei einer gelöschten Datei, für alle, die sie zuletzt sehen durften. „Dateien herunterladen“ ist auch hier nötig. Wer die Datei nicht sehen darf, dem antwortet der Server genauso wie bei einer Fassung, die es nicht gibt.

**Anhänge im Chat:** Sie gehen genauso zum Server. Danach steht der Inhalt in der Nachricht statt in einer Datei. `GET /api/chat/content?message=…&attachment=0` liefert den ersten Anhang einer Nachricht an alle, die sie lesen und Dateien herunterladen dürfen. Zum Anzeigen hängt die App `&show=true` an. Dann genügt es bei Bildern, Videos und Tonaufnahmen, die Nachricht lesen zu dürfen. Bei einer Direktnachricht sind das nur die beiden, auch kein Admin. Ist die Nachricht gelöscht, antwortet der Server mit `404` und entfernt den Inhalt bei einer der nächsten Reinigungen.

**3D-Modelle:** Auch sie gehen genauso zum Server. Danach stehen Name, Prüfsumme und Größe am Projekt im Verlauf. `GET /api/models/content?project=…&hash=…` liefert den Inhalt an alle, die in diesem Projekt „Projekte lesen“ dürfen. Ohne dieses Recht kommt immer `403`, auch wenn es das Modell nicht gibt. Die Prüfsumme muss zu einem Modell gehören, das dieses Projekt hat oder hatte. Sonst und bei einem gelöschten Projekt antwortet der Server mit `404`. Ersetzte und entfernte Modelle bleiben erhalten, damit der Verlauf sie zurückholen kann.

**Platz:** Eine einzelne Datei darf höchstens 10 GB groß sein, alle zusammen 100 GB. Beides lässt sich [einstellen](#einstellungen). Für eine angefangene Datei hält der Server sofort den ganzen Platz frei. Beim Start und alle sechs Stunden entfernt er, was sieben Tage lang niemand fortgesetzt oder verwendet hat. Frühere Fassungen bleiben erhalten.

## Dateien freigeben

- Eine Freigabe hängt an einer Datei oder einem Ordner. Beim Ordner gilt sie für alles, was gerade darin liegt.
- `GET /api/files/shares` antwortet mit `may_change` und einer Liste `people` aus `account`, `name`, `is_direct` und `folder`. Bei einer Freigabe über einen Ordner darüber ist `is_direct` falsch, und `folder` nennt ihn, falls die fragende Person ihn sehen darf.
- Admins und Personen mit den Rechten „Dateien lesen“ und „Alle Dateien lesen“ sehen alles, auch ohne in der Liste zu stehen.
- Wer eine Datei nicht sehen darf, bekommt dieselbe Antwort wie bei einer, die es nicht gibt.
- Freigeben braucht eine Verbindung zum Server. Eine zurückgenommene Freigabe gilt sofort nicht mehr.
- Der Abgleich schickt Einträge zu Dateien nur an Geräte von Leuten mit Zugriff, siehe [ABGLEICH.md](ABGLEICH.md#dateien-nur-für-leute-mit-zugriff).

## Links nach außen

Ein Link öffnet genau eine Datei oder einen Ordner, auch für Leute ohne Konto. Auf der Website und in der App verwaltest du Links und Freigaben im Projekt unter „Dateien“ mit dem Knopf „Zugriff“.

| Art | Angabe beim Anlegen | Wer kommt hinein? |
| --- | --- | --- |
| offen | keine | alle mit dem Link |
| mit Passwort | `password`, 8 bis 256 Zeichen | wer auch das Passwort kennt |
| nur mit Anmeldung | `"needs_sign_in": true` | jedes Konto auf diesem Server, auch ohne eigenen Zugriff auf die Datei |

- Anlegen und zurücknehmen darf Links, wer die Datei sieht, „Dateien schreiben“ und „Dateien herunterladen“ hat. Ohne das Recht zum Herunterladen käme man sonst über den eigenen Link an den Inhalt.
- `expires_at` ist der Ablauf in Millisekunden seit 1970. Ohne Angabe gilt der Link, bis ihn jemand zurücknimmt.
- Die Antwort auf das Anlegen enthält `path`. Zusammen mit der Adresse des Servers ist das der Link. Er besteht aus 128 Bit Zufall und lässt sich nicht erraten.
- `GET /api/files/links` nennt auch Links zu Ordnern darüber und abgelaufene. `path` und `id` stehen nur bei Links, die die fragende Person selbst zurücknehmen darf.
- Ein Ordner zeigt immer, was gerade darin liegt, und nie etwas darüber oder daneben.
- Name, Größe und [Vorschau](#vorschau) erscheinen erst nach Passwort oder Anmeldung.
- Falsche, abgelaufene und zurückgenommene Links antworten alle gleich mit `404`, ebenso Links zu gelöschten Dateien. Kommt die Datei wieder, gilt der Link weiter.
- Zurücknehmen wirkt sofort. Eine laufende Übertragung geht noch zu Ende.
- Falsche Passwörter bremst der Server wie bei der Anmeldung, aber für alle Empfänger eines Links zusammen. Wer das Passwort schon eingegeben hat, merkt davon nichts.
- Verliert die Person, die den Link angelegt hat, später Rechte oder ihr Konto, bleibt er trotzdem gültig. Alle, die Links zu der Datei anlegen dürfen, können ihn zurücknehmen.

Die Links stehen lesbar in der Datenbank und damit in jedem Backup, Passwörter nur als Hash. In das Protokoll schreibt der Server keine Links. Ein Proxy davor tut das oft, siehe [Von anderen Geräten erreichen](#von-anderen-geräten-erreichen).

## Vorschau

Die Seiten hinter Links nach außen und Tempshares zeigen Dateien gleich an, soweit der Browser das kann:

| Art | Endungen | Auf der Seite |
| --- | --- | --- |
| Bild | `png`, `jpg`, `gif`, `webp`, `avif`, `bmp` | gleich zu sehen, über 15 MB erst nach „Ansehen“ |
| Video | `mp4`, `m4v`, `mov`, `webm` | erstes Bild und Abspielen, ab dem siebten Video ohne Bild |
| Ton | `mp3`, `m4a`, `wav`, `ogg`, `opus`, `flac` | Abspielen |
| PDF, Text | `pdf`, `txt`, `csv`, `md` und andere | Knopf „Ansehen“. Ist es die einzige Datei, steht sie gleich auf der Seite, ein PDF nur am Rechner |

- Alles andere lässt sich nur laden, auch SVG und HTML, weil darin Skripte stehen können.
- Ob ein Video läuft, hängt vom Browser und vom Format darin ab. „Laden“ geht immer.
- Bilder lädt der Browser erst, wenn man zu ihnen kommt, und von Videos nur die nötigen Teile. Vorschauen in Messengern lesen nur die Seite selbst und übertragen keine Dateien.

Welche Dateien dazugehören, steht in `crates/ep-core/src/preview.rs`.

## Tempshare

Ein [Tempshare](ARCHITEKTUR.md#tempshare) gibt Dateien kurz weiter, auch an Leute ohne Konto. Die Datei bleibt auf dem Gerät des Absenders. Der Server reicht sie nur durch und speichert weder Inhalt noch Name oder Link. Auf der Website geht das unter „Kurz teilen“, solange die Seite offen bleibt. Die Desktop-App teilt auch mit geschlossenem Fenster weiter.

Es gibt zwei Codes: „Über das Internet“ und „Hier im Netz“. Für den zweiten braucht der Server eine [Adresse im lokalen Netz](#adresse-im-lokalen-netz).

1. Das Gerät verbindet sich mit `/api/temp-shares`, erfährt die lokale Adresse und schickt Schlüssel, Dateinamen, Dauer und auf Wunsch ein Passwort. Aus dem zufälligen Schlüssel ergibt sich der Link, aber nicht umgekehrt.
2. Wer den Link öffnet, sieht Name, Größe, Absender und eine [Vorschau](#vorschau). Sie zählt nicht als Download, darum sieht der Absender davon nichts.
3. Der Server fordert die Datei in Stücken von höchstens 1 MiB beim Gerät an, höchstens 4 MiB auf einmal. Das nächste Stück holt er erst, wenn der Empfänger Platz hat.

Die Desktop-App kann einen Link auch [selbst laden](ARCHITEKTUR.md#tempshare). Dafür fragt sie das Gerät über den Server zusätzlich nach Prüfsummen, auch noch nach dem Ablauf, damit ein laufender Download fertig werden kann. Sie teilen sich die Plätze mit den Vorschauen. Ein älteres Gerät kündigt beim Teilen keine Prüfsummen an. Dann fragt der Server es nicht danach und antwortet mit `501`, und die App hält das Laden an.

Die Nachrichten stehen in `crates/ep-sync/src/temp_share.rs`.

| Fall | Was passiert |
| --- | --- |
| Verbindung des Geräts bricht ab | Es hat 60 Sekunden, um sich mit demselben Schlüssel wieder zu melden. Laufende Downloads warten so lange und gehen dann weiter. Danach endet der Tempshare. |
| Gerät meldet sich später wieder, oder der Server wurde neu gestartet | Mit demselben Schlüssel entsteht derselbe Link. Unterbrochene Downloads lassen sich fortsetzen. |
| Download bricht ab | Der Browser setzt mit `Range` und `If-Range` fort. Hat sich die Datei geändert, bekommt er sie von vorn. |
| Datei ändert sich während des Downloads | Der Server trennt die Verbindung, der Download gilt im Browser als fehlgeschlagen. |
| Recht „Kurz teilen“ entzogen, Konto gesperrt oder gelöscht | Alle Tempshares des Kontos enden sofort. Eine Abmeldung oder eine entzogene Rolle in Keycloak bemerkt der Server höchstens 20 Sekunden, nachdem sie bei ihm gilt. |
| Link falsch, abgelaufen oder beendet, Gerät zu lange weg | Die Antwort ist immer dieselbe Seite mit `404`. |

**Grenzen je Konto:** 20 Tempshares mit je 100 Dateien und 10 Downloads gleichzeitig. Mehr Downloads lehnt der Server mit `503` ab. Dazu kommen 8 Vorschauen, weitere warten bis zu einer Minute. Falsche Passwörter bremst er wie bei der Anmeldung, aber für alle Empfänger eines Links zusammen.

Was ein Proxy davor braucht, steht unter [Von anderen Geräten erreichen](#von-anderen-geräten-erreichen).

## Passwort vergessen

**Lokaler Admin:** Sein Passwort lässt sich nur direkt auf dem Server neu setzen, während der Server läuft:

```sh
docker compose exec server ep-server reset-admin-password
```

Der Befehl zeigt den Namen des Kontos und fragt zweimal nach dem neuen Passwort. Beim Tippen siehst du nichts. So steht es weder im Protokoll noch im Verlauf der Befehle. Danach sind alle Geräte dieses Kontos abgemeldet. Einen neuen Admin legt der Befehl nicht an. Ist der Server noch nicht eingerichtet, lehnt er ab.

Ohne Docker heißt der Befehl `ep-server reset-admin-password` und braucht dasselbe `EP_DATA_DIR` wie der Server. Führ ihn mit demselben Benutzer aus. Skripte können das Passwort als erste Zeile über die Standardeingabe schicken.

**Andere lokale Konten:** Ein Admin setzt ein neues Passwort über `PUT /api/accounts/password`. Beim lokalen Admin lehnt der Server das immer ab, auch wenn ein Admin aus Keycloak fragt.

**Konten aus Keycloak:** Ihr Passwort kennt nur Keycloak. Es lässt sich nur dort ändern.

## Anmeldung über Keycloak

Dein Team kann sich mit Konten aus Keycloak anmelden. Andere OIDC-Anbieter sollten auch gehen, geprüft ist nur Keycloak 26.8.

**In Keycloak** richtest du im Realm deines Teams ein:

1. Einen Client vom Typ „OpenID Connect“, zum Beispiel `event-planner`. Schalte „Client authentication“ ein und lass als Ablauf nur „Standard flow“ an.
2. Unter „Valid redirect URIs“ die Adresse deines Servers mit `/api/oidc/callback` am Ende, zum Beispiel `https://plan.example.com/api/oidc/callback`.
3. Eine Realm-Rolle für den Zugang, zum Beispiel `planner`. Gib sie allen, die den Event Planner nutzen dürfen. Alle anderen lehnt der Server ab, auch wenn Name und Passwort stimmen.
4. Eine Realm-Rolle für Admins, zum Beispiel `planner-admin`. Gib sie allen, die Admin sein sollen. Die Zugangsrolle brauchen sie nicht zusätzlich.
5. Damit der Server die Rollen sieht, müssen sie im ID-Token stehen. Öffne im Client unter „Client scopes“ den Eintrag `event-planner-dedicated` und lege einen Mapper „User Realm Role“ an: „Token Claim Name“ ist `realm_access.roles`, „Multivalued“ und „Add to ID token“ sind an.

Für die stündliche Nachfrage braucht der Server ein Token, das länger gilt als die Sitzung im Browser („Offline Access“). In Keycloak ist das voreingestellt. Hast du daran etwas geändert, achte darauf:

- Der Client hat den Client Scope `offline_access` als „Optional“, und alle, die sich anmelden, haben die Realm-Rolle `offline_access`. Sonst scheitert die Anmeldung.
- „Offline Session Idle“ steht in den Realm-Einstellungen auf mindestens 14 Tagen. Voreingestellt sind 30. Endet die Sitzung in Keycloak früher, muss sich die Person neu anmelden.
- „Revoke Refresh Token“ ist aus. Sonst kann ein Verbindungsabbruch im falschen Moment jemanden abmelden.

Das Token liegt nur in der Datenbank des Servers. Er schickt es ausschließlich an Keycloak und schreibt es nicht ins Protokoll. Behandle Kopien der Datenbank trotzdem wie Passwörter.

**Hat Keycloak ein Zertifikat von einer eigenen Zertifizierungsstelle**, etwa der deiner Firma, vertraut der Server ihm zuerst nicht. Gib ihm das Stammzertifikat mit:

1. Lege neben `compose.yaml` den Ordner `certificates` an und kopiere das Stammzertifikat als Textdatei (PEM) hinein, zum Beispiel als `firma.pem`. Sie beginnt mit `-----BEGIN CERTIFICATE-----`. Ordner und Datei müssen für alle lesbar sein. Der geheime Schlüssel der Zertifizierungsstelle gehört nicht dorthin.
2. Lege daneben die Datei `compose.override.yaml` an:

   ```yaml
   services:
     server:
       environment:
         SSL_CERT_DIR: /certificates
       volumes:
         - ./certificates:/certificates:ro
   ```

3. Starte den Server mit `docker compose up --detach` neu.

Die öffentlichen Zertifizierungsstellen gelten weiter. Abschalten lässt sich die Prüfung nicht.

**Beim Server** richtet der lokale Admin die Anmeldung im laufenden Betrieb auf der Website ein, unter „Personen“ und dann „Anmeldung über Keycloak“. Admins aus Keycloak dürfen das nicht: Wer Anbieter und Adminrolle festlegt, bestimmt auch, wer Admin wird. Die Seite nutzt diese Schnittstelle:

| Anfrage | Wirkung |
| --- | --- |
| `GET /api/oidc/settings` | zeigt unter `active`, was gilt, und unter `draft`, was gespeichert ist, aber noch nicht gilt |
| `PUT /api/oidc/settings` | speichert einen neuen Entwurf |
| `POST /api/oidc/settings/test` | prüft, ob Keycloak unter der Adresse im Entwurf antwortet |
| `GET /api/oidc/settings/test-login` | Probeanmeldung mit dem Entwurf, im Browser öffnen |
| `POST /api/oidc/settings/activate` | der Entwurf gilt ab jetzt |
| `POST /api/oidc/settings/turn-off` | schaltet die Anmeldung über Keycloak ab |

`PUT` nimmt diese Angaben an:

```json
{
  "issuer": "https://login.example.com/realms/team",
  "client_id": "event-planner",
  "client_secret": "steht im Client unter „Credentials“",
  "redirect_urls": ["https://plan.example.com/api/oidc/callback"],
  "access_role": "planner",
  "admin_role": "planner-admin",
  "roles_claim": "realm_access.roles"
}
```

- **Reihenfolge:** speichern, Probeanmeldung machen, aktivieren. Bis zum Aktivieren gilt das Bisherige weiter. Ohne gelungene Probeanmeldung lehnt der Server das Aktivieren ab.
- **Probeanmeldung:** Sie zeigt den erkannten Namen und ob die Adminrolle gefunden wurde. Sie klappt nur mit einem Konto, das sich danach auch anmelden dürfte. So merkst du vor dem Aktivieren, wenn die Rolle falsch geschrieben ist oder der Mapper fehlt. Keycloak merkt sich deine Anmeldung: Für ein anderes Konto melde dich dort zuerst ab. Bei der Probe entsteht weder ein Konto noch eine Sitzung.
- **Client-Secret:** Der Server zeigt es nie wieder an, nur `client_secret_is_set`. Lässt du es beim Ändern leer, bleibt das alte. Bei einer neuen Adresse des Anbieters musst du es neu eingeben. Für einen Client ohne Secret schickst du `"remove_client_secret": true`.
- **Pflicht** ist `access_role`, die Zugangsrolle. Groß- und Kleinschreibung zählt.
- **Optional** sind `admin_role` und `roles_claim`. Ohne Adminrolle wird niemand über Keycloak Admin.
- **Sitzungen:** Ändern sich Anbieter, Client, Zugangsrolle, Adminrolle oder das Feld mit den Rollen oder schaltest du ab, werden alle abgemeldet, die über Keycloak angemeldet sind.
- **Abschalten:** Die Einstellungen bleiben als Entwurf erhalten, außer es gibt schon einen neueren. Vor dem Einschalten brauchen sie eine neue Probeanmeldung.
- **Lokale Konten** lassen sich nicht abschalten. Mit ihnen kommst du auch bei falschen Einstellungen immer hinein.
- **Protokoll:** Jede Änderung steht dort mit Person und Zeit, solange `EP_LOG` auf `info` oder `debug` steht.

Das Secret liegt verschlüsselt in der Datenbank. Der Schlüssel dazu ist die Datei `oidc-secret.key` daneben im Datenverzeichnis. Sichere immer beides zusammen. Fehlt der Schlüssel, startet der Server trotzdem und du gibst das Secret neu ein.

**Startwerte:** Solange noch nie etwas gespeichert wurde, gelten die Variablen `EP_OIDC_…` aus der Datei `.env` neben `compose.yaml`, ohne Probeanmeldung. Ab dem ersten Speichern oder Abschalten haben sie keine Wirkung mehr.

```sh
EP_OIDC_ISSUER=https://login.example.com/realms/team
EP_OIDC_CLIENT_ID=event-planner
EP_OIDC_CLIENT_SECRET=steht im Client unter „Credentials“
EP_OIDC_REDIRECT_URLS=https://plan.example.com/api/oidc/callback
EP_OIDC_ACCESS_ROLE=planner
EP_OIDC_ADMIN_ROLE=planner-admin
```

**Update von einer Version ohne Zugangsrolle:** Trag sie nach. Bis dahin kommen über Keycloak nur Admins hinein, alle anderen sind abgemeldet. Lokale Konten sind nicht betroffen.

Auf der Anmeldeseite erscheint dann zusätzlich „Mit dem Konto deines Teams anmelden“.

- **Wer darf sich anmelden?** Nur, wer die Zugangsrolle oder die Adminrolle hat. Beim ersten Mal entsteht ein Konto ohne Rechte. Die Person sieht erst etwas, wenn ein Admin ihr Rechte gibt.
- **Wer ist Admin?** Nur, wer die Rolle hat. Eine Anmeldung über Keycloak gilt höchstens 14 Tage, auch bei täglicher Nutzung.
- **Wie schnell wirken Änderungen?** Bei jeder Anmeldung sofort. Außerdem fragt der Server bei Keycloak nach, sobald jemand die App oder die Website öffnet oder neu lädt. Eine neue oder entzogene Rolle wirkt dann meistens nach wenigen Sekunden. Das Öffnen wartet nicht darauf, und innerhalb von 10 Sekunden fragt der Server für dasselbe Konto nur einmal. Für alle, die nichts öffnen, fragt er etwa stündlich nach. Entziehst du eine Rolle oder sperrst du das Konto, wirkt das spätestens nach gut einer Stunde: Ohne die Adminrolle ist die Person auf allen Geräten kein Admin mehr. Ohne Zugangs- und Adminrolle oder mit gesperrtem Konto ist sie überall abgemeldet. Dann zeigt ihr auch der [Kalender](KALENDER.md#konten-aus-keycloak) nichts mehr. Meldet sie sich vorher neu an, gilt der neue Stand sofort.
- **Wer abgemeldet ist, weil die Rolle fehlte,** meldet sich mit der Rolle einfach neu an.
- **Keycloak nicht erreichbar?** Dann bleibt alles, wie es ist, höchstens bis zum Ende der 14 Tage. Der Server versucht es alle 5 Minuten wieder.
- **Lokale Konten** bleiben getrennt, auch bei gleichem Namen oder gleicher E-Mail. Sie funktionieren weiter, wenn Keycloak ausfällt.
- **Mehrere Adressen:** Trag alle Rücksprungadressen ein, auch in Keycloak. Der Server nimmt die, unter der er gerade aufgerufen wird. Dafür muss der Proxy die Angabe `Host` weitergeben, bei nginx mit `proxy_set_header Host $host;`.
- **Zwei Hauptserver:** Beide bekommen dieselben Werte und brauchen eine eigene Rücksprungadresse. Wer sich an beiden anmeldet, hat dort dieselbe Kennung.
- **Abmelden** beendet nur die Sitzung im Event Planner, nicht die bei Keycloak. Das gespeicherte Token löscht der Server dabei. Nur wenn die Person App-Passwörter oder einen Link für den Kalender hat, behält er das letzte, um [weiter nachzufragen](KALENDER.md#konten-aus-keycloak).
- Ändert sich die Adresse des Anbieters, gelten alle als neue Personen und bekommen neue Konten.

### Desktop-App und Keycloak

Die [Desktop-App](../crates/ep-app/README.md) öffnet zum Anmelden den normalen Browser. In Keycloak ist dafür nichts zusätzlich einzustellen, die Rücksprungadresse bleibt die des Servers.

1. Die App lauscht auf einem freien Anschluss von `127.0.0.1`, denkt sich ein Geheimnis aus und öffnet `/api/oidc/app-login`. Von dem Geheimnis schickt sie nur die SHA-256-Prüfsumme (`challenge`) mit.
2. Die Person meldet sich bei Keycloak an. Der Server prüft das wie bei der Website.
3. Der Server schickt den Browser mit einem Einmalcode zurück zur App. Das Ziel ist immer `127.0.0.1`, also der Rechner, an dem sich die Person gerade angemeldet hat.
4. Die App tauscht Code und Geheimnis gegen ihre eigene Sitzung. Der Browser bekommt sie nicht.

Der Code gilt eine Minute und nur für einen Versuch. Wer ihn abfängt, kann ohne das Geheimnis nichts damit anfangen.

## Daten

Alles Dauerhafte liegt im Container unter `/data`, im Docker-Volume `event-planner_data`. Es bleibt bei Neustarts, Updates und `docker compose down` erhalten.

**Vorsicht:** `docker compose down --volumes` löscht alle Daten. Automatische Backups entstehen erst, wenn du sie einrichtest, siehe [Backups](backup.md).

Statt des Volumes geht auch ein eigener Ordner. Der Server läuft als Nutzer 65532, nicht als root. Dieser Nutzer muss dort schreiben dürfen, unter Linux zum Beispiel so:

```sh
sudo install -d -o 65532 -g 65532 /srv/event-planner
```

Der Ordner muss auf einem lokalen Laufwerk liegen. Auf Netzlaufwerken kann die Datenbank kaputtgehen.

## Einstellungen

Diese Werte liest `compose.yaml` aus der Umgebung oder aus einer Datei `.env` daneben. Die Zeilen mit `EP_OIDC_…` sind nur [Startwerte](#anmeldung-über-keycloak):

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_PUBLISH` | Adresse und Port auf dem Rechner | `127.0.0.1:8080` |
| `EP_LOG` | Protokoll: `error`, `warn`, `info` oder `debug` | `info` |
| `EP_FILE_SIZE_LIMIT_GB` | größte erlaubte Datei in Gigabyte, als ganze Zahl | `10` |
| `EP_STORAGE_LIMIT_GB` | Platz für alle Dateien zusammen in Gigabyte. Lass auf dem Laufwerk noch Platz für die Datenbank | `100` |
| `EP_OIDC_ISSUER` | Adresse des Realms, genau wie Keycloak sie nennt | nur lokale Konten |
| `EP_OIDC_CLIENT_ID` | Name des Clients in Keycloak | Pflicht mit Keycloak |
| `EP_OIDC_CLIENT_SECRET` | Geheimnis des Clients | öffentlicher Client |
| `EP_OIDC_REDIRECT_URLS` | erlaubte Rücksprungadressen, durch Leerzeichen getrennt | Pflicht mit Keycloak |
| `EP_OIDC_ACCESS_ROLE` | Rolle, ohne die sich niemand anmelden darf, außer mit der Adminrolle | nur Admins kommen über Keycloak hinein |
| `EP_OIDC_ADMIN_ROLE` | Rolle, die jemanden zum Admin macht | niemand wird über Keycloak Admin |
| `EP_OIDC_ROLES_CLAIM` | wo im Token die Rollen stehen | `realm_access.roles` |
| `EP_BACKUP_…` | Backups, siehe [Backups](backup.md#einstellungen) | aus |

Ohne Docker, zum Beispiel beim Entwickeln, liest das Programm diese Variablen:

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_DATA_DIR` | Datenverzeichnis, muss schon vorhanden sein | Pflicht |
| `EP_LISTEN` | IP-Adresse und Port | `127.0.0.1:8080` |
| `EP_WEB_DIR` | Ordner mit der [fertig gebauten Website](../crates/ep-web/README.md) | nur die Schnittstelle |
| `EP_LOG`, `EP_FILE_SIZE_LIMIT_GB`, `EP_STORAGE_LIMIT_GB` und `EP_OIDC_…` | wie oben | wie oben |
| `EP_BACKUP_DIR` | Ordner für Backups | mit `EP_BACKUP_KEY` [nur in Google Drive](backup.md#nur-in-google-drive) |
| `EP_BACKUP_KEY`, `EP_BACKUP_TIME`, `EP_BACKUP_KEEP_DAYS` | wie unter [Backups](backup.md#einstellungen) | aus |

```sh
mkdir -p target/data
EP_DATA_DIR=target/data cargo run --package ep-server
```

## Von anderen Geräten erreichen

Der Server verschlüsselt nicht selbst. Deshalb ist er ohne weitere Einstellung nur vom eigenen Rechner aus erreichbar. Für den Zugriff von außen gehört ein Proxy davor, der HTTPS übernimmt, zum Beispiel Caddy, nginx oder Traefik. Er läuft auf demselben Rechner und leitet an `127.0.0.1:8080` weiter. Der Proxy muss auch WebSockets durchlassen, sonst geht der Abgleich nicht. Bei nginx braucht das eine eigene Einstellung (`Upgrade` und `Connection`).

Für den [Kalender](KALENDER.md) muss der Proxy außerdem `X-Forwarded-Proto` mitschicken. Daran erkennt der Server, dass die Verbindung verschlüsselt ist. Caddy und Traefik machen das von selbst, bei nginx gehört diese Zeile dazu:

```nginx
proxy_set_header X-Forwarded-Proto $scheme;
```

Zum [Hochladen von Dateien](#dateien-hoch--und-herunterladen) muss der Proxy Anfragen bis 8 MiB durchlassen. Bei nginx ist nur 1 MB voreingestellt, dort gehört diese Zeile in den `server`-Block:

```nginx
client_max_body_size 10m;
```

Caddy und Traefik haben von sich aus keine solche Grenze, bei Cloudflare liegt sie weit darüber. Mehr als eine Minute Wartezeit braucht das Hochladen nicht, auch nicht bei sehr großen Dateien.

Für den [Tempshare](#tempshare) darf der Proxy Downloads nicht zwischenspeichern und nicht zu früh abbrechen:

- **Zwischenspeichern:** Der Server schickt `X-Accel-Buffering: no` mit, damit nginx keine Datei auf der Festplatte ablegt. Schalte das nicht mit `proxy_ignore_headers` ab. Nutzt du einen anderen Proxy, prüfe, dass er Antworten sofort weitergibt.
- **Wartezeit:** Fehlt das Gerät des Absenders kurz, kommt bis zu 60 Sekunden lang nichts. Der Proxy muss länger warten. Bei nginx sind 60 Sekunden voreingestellt, das ist zu knapp.
- **Protokoll:** Viele Proxys schreiben jede Adresse mit, also auch die Links. Bis zum Ablauf kann damit laden, wer das Protokoll lesen darf. Schalte es für `/s/` am besten aus.

Bei nginx sieht das so aus. Übernimm die Zeilen mit `proxy_set_header` aus deinem `location /` auch hierher:

```nginx
location /s/ {
    proxy_pass http://127.0.0.1:8080;
    proxy_read_timeout 120s;
    access_log off;
}
```

Auch die [Links nach außen](#links-nach-außen) unter `/f/` gehören nicht in das Protokoll des Proxys. Sie gelten oft lange. Bei nginx übernimmst du auch hier die Zeilen mit `proxy_set_header`:

```nginx
location /f/ {
    proxy_pass http://127.0.0.1:8080;
    access_log off;
}
```

Dasselbe gilt für den [Link zum Abonnieren des Kalenders](KALENDER.md#über-einen-link-abonnieren) unter `/calendar/`. Er gilt, bis die Person ihn erneuert oder abschaltet:

```nginx
location /calendar/ {
    proxy_pass http://127.0.0.1:8080;
    access_log off;
}
```

Mit `EP_PUBLISH=0.0.0.0:8080` nimmt der Server Anfragen aus dem ganzen Netz an, unverschlüsselt. Zum Ausprobieren im Browser reicht das nicht: Die Seite lädt auf anderen Geräten zwar, sagt dort aber nur, dass die Anmeldung HTTPS braucht. Ohne Verbindung startet die Seite dort auch nicht. Nutze es höchstens, wenn der Proxy auf einem anderen Rechner läuft, und nur in einem Netz, dem du vertraust.

## Adresse im lokalen Netz

Steht der Server im selben Netz wie eure Geräte, müssen große Dateien nicht über das Internet laufen. Dafür bekommt er eine zweite Adresse, die nur im lokalen Netz gilt. Im [Tempshare](#tempshare) steht sie im Code „Hier im Netz“. Der Server kann sie nicht selbst herausfinden, weil er meist in Docker läuft.

Im Beispiel ist der Server aus dem Internet unter `plan.example.com` erreichbar und hat im lokalen Netz die feste IP-Adresse `192.168.1.20`.

1. **Name:** Lege bei deiner Domain einen DNS-Eintrag vom Typ `A` an, der `lan.example.com` auf `192.168.1.20` zeigen lässt. Die IP-Adresse steht dann öffentlich im DNS, erreichbar ist der Server darüber von außen nicht.
2. **Zertifikat:** Fremde Handys müssen es ohne Warnung annehmen, ein selbst erstelltes reicht also nicht. Let's Encrypt erreicht `lan.example.com` nicht und kann den Namen nur über einen DNS-Eintrag prüfen (DNS-Challenge). Das können zum Beispiel certbot, Traefik und Caddy. Caddy braucht dafür ein Modul für deinen DNS-Anbieter.
3. **Proxy:** Er nimmt `lan.example.com` auf Port 443 an, auch aus dem lokalen Netz, und leitet wie bei der anderen Adresse an `127.0.0.1:8080` weiter. Es gelten dieselben Hinweise wie unter [Von anderen Geräten erreichen](#von-anderen-geräten-erreichen).
4. **Testen:** Öffne `https://lan.example.com/health` auf einem Handy im WLAN. Dort muss ohne Warnung „bereit“ stehen.
5. **Eintragen:** Melde dich auf der Website als Admin an und trag unter „Kurz teilen“, „Adresse im lokalen Netz“ `https://lan.example.com` ein. Sie gilt sofort, auch für alles, was gerade geteilt wird.

So sieht das mit Caddy aus. `<anbieter>` ist der Name des Moduls, der Schlüssel steht in einer Umgebungsvariable:

```caddyfile
plan.example.com {
    reverse_proxy 127.0.0.1:8080
}

lan.example.com {
    tls {
        dns <anbieter> {env.DNS_API_TOKEN}
    }
    reverse_proxy 127.0.0.1:8080
}
```

Wenn etwas nicht geht:

- **Der Name wird im WLAN nicht gefunden:** Manche Router blockieren Namen, die auf eine lokale IP-Adresse zeigen. Bei der FRITZ!Box heißt das DNS-Rebind-Schutz. Trag `lan.example.com` dort als Ausnahme ein.
- **Der Code geht nur bei manchen Handys nicht:** Sie sind vielleicht im Mobilfunk oder im Gäste-WLAN. Dort klappt der Code „Über das Internet“.

Der Server prüft beim Speichern nur den Aufbau: `https://`, ein Name oder eine IP-Adresse und höchstens ein Port. Ob die Adresse erreichbar ist, prüft er nicht. Server 2 übernimmt sie nicht, weil er meist in einem anderen Netz steht.

## Zustand prüfen

`GET /health` braucht keine Anmeldung.

| Antwort | Bedeutung |
| --- | --- |
| `200`, „bereit“ | Server und Datenbank antworten. |
| `503`, „nicht bereit“ | Der Server läuft, erreicht aber seine Datenbank nicht. Der Grund steht im Protokoll. |

Docker fragt das alle 30 Sekunden ab und zeigt das Ergebnis mit `docker compose ps`. Ob noch Speicherplatz frei ist, prüft die Abfrage nicht.

## Beenden

Beim Stoppsignal nimmt der Server keine neuen Anfragen an. Laufende bekommen noch 6 Sekunden, dann schließt er die Datenbank. Ein laufendes Backup bricht er ab und beginnt es nach dem Start neu. Gespeicherte Änderungen überstehen auch einen Absturz.

## Container testen

```sh
docker compose build
scripts/test-container.sh
scripts/test-two-servers.sh
```

Das zweite Skript prüft den zweiten Hauptserver und braucht zusätzlich Rust. Beide lassen deine Daten in Ruhe. GitHub führt sie bei jedem Pull Request aus.

Die Anmeldung über Keycloak prüft `scripts/test-keycloak.sh` mit einem echten Keycloak in Docker. Auch das läuft bei jedem Pull Request.
