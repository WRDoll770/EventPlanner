# Server betreiben

> **Stand:** Der Server startet, legt seine Datenbank an und meldet, ob er bereit ist. Einrichtung, Anmeldung und der Abgleich mit Geräten gehen bisher nur über die Schnittstelle, die Website nutzt sie noch nicht.

## Starten

Du brauchst Git und [Docker](https://docs.docker.com/get-started/get-docker/) mit Compose ab Version 2.

```sh
git clone https://github.com/WRDoll770/EventPlanner.git
cd EventPlanner
docker compose up --detach --wait
```

Der erste Start dauert einige Minuten, weil Docker den Server baut. Danach zeigt diese Adresse „bereit“:

```sh
curl http://localhost:8080/health
```

| Aufgabe | Befehl |
| --- | --- |
| Protokoll ansehen | `docker compose logs --follow` |
| Beenden | `docker compose down` |
| Neue Version holen | `git pull`, danach `docker compose up --build --detach --wait` |

Nach einem Neustart des Rechners startet der Server von selbst wieder, außer du hast ihn beendet.

## Einrichten

Beim ersten Start legst du den einen lokalen Admin an. Dafür brauchst du den Einmalcode aus dem Protokoll. So kann niemand Fremdes einen frisch gestarteten Server übernehmen.

```sh
docker compose logs | grep Einmalcode
```

Solange der Server nicht eingerichtet ist, entsteht bei jedem Start ein neuer Code. Es gilt immer der letzte.

Schreib Code, Name und Passwort in eine Datei `setup.json`. Dann steht das Passwort nicht im Verlauf der Befehle:

```json
{ "code": "ABCDE-FGHJK-LMNPQ-RSTUV", "name": "Kim", "password": "hier dein Passwort" }
```

```sh
curl --json @setup.json http://localhost:8080/api/setup
rm setup.json
```

Danach ist die Einrichtung dauerhaft geschlossen. Es gibt keinen Weg, das Passwort des Admins ohne das alte zurückzusetzen. Bewahre es gut auf.

## Konten und Anmeldung

Alle Adressen nehmen JSON an und lehnen unbekannte Angaben ab. Fehler kommen als `{"error": "…"}` mit einem Text für die Person.

| Anfrage | Angaben | Wer | Wirkung |
| --- | --- | --- | --- |
| `POST /api/setup` | `code`, `name`, `password` | wer den Code hat | legt den lokalen Admin an, nur einmal |
| `POST /api/session` | `name`, `password` | alle | meldet an und setzt das Cookie |
| `GET /api/session` | | Angemeldete | zeigt Kennung, Name, Einzelrechte und ob die Person Admin ist |
| `DELETE /api/session` | | alle | meldet dieses Gerät ab |
| `PUT /api/password` | `current_password`, `new_password` | Angemeldete | ändert das eigene Passwort und meldet alle anderen Geräte ab |
| `POST /api/accounts` | `name`, `password` | Admin | legt ein Konto ohne Rechte an |
| `GET /api/accounts` | | Admin | zeigt alle Konten, siehe [Nutzer verwalten](#nutzer-verwalten) |
| `PUT /api/accounts/permission` | `account`, `permission`, `enabled` | Admin | schaltet ein einzelnes Recht |
| `PUT /api/accounts/blocked` | `account`, `blocked` | Admin | sperrt oder entsperrt ein lokales Konto |
| `GET /api/accounts/permission-log` | `?before=…` | Admin | zeigt, wer wann welches Recht geändert hat |
| `GET /api/sync` | WebSocket, siehe [ABGLEICH.md](ABGLEICH.md) | Angemeldete | gleicht Änderungen mit einem Gerät ab |

- Passwörter haben 12 bis 256 Zeichen. Bei Namen zählt die Groß- und Kleinschreibung nicht.
- Nach 5 Fehlversuchen wartet ein Name 5 Sekunden, danach immer länger, höchstens 60. Der Server antwortet dann mit `429`. Wer schon angemeldet ist, merkt davon nichts.
- Ein Gerät bleibt angemeldet, bis es sich 14 Tage lang nicht gemeldet hat.
- Das Cookie überträgt der Browser nur verschlüsselt oder an `localhost`. Von anderen Geräten aus geht die Anmeldung im Browser deshalb nur über HTTPS.
- Keine Adresse macht ein Konto zum Admin.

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

Diese Kennung gehört bei den anderen Anfragen in `account`. Es gibt vier Rechte:

| `permission` | Recht |
| --- | --- |
| `edit_projects` | Projekte bearbeiten |
| `view_all_files` | Alle Dateien sehen |
| `edit_material` | Material bearbeiten |
| `resolve_conflicts` | Konflikte entscheiden |

- **Rechte gelten sofort**, auch auf Geräten, die gerade verbunden sind. Änderungen, die ein Gerät ohne Verbindung gemacht hat, prüft der Server erst beim Abgleich. Fehlt das Recht dann, lehnt er sie ab.
- **Admins** dürfen auch ohne Einzelrechte alles. `is_admin` lässt sich nur ansehen, nicht ändern.
- **Eine Sperre** meldet alle Geräte des Kontos ab und trennt sie sofort. Rechte und Daten bleiben erhalten. Nach dem Entsperren muss sich die Person neu anmelden. Der lokale Admin lässt sich nicht sperren.
- **Das Protokoll** zeigt die neuesten 100 Änderungen zuerst. Ältere kommen mit `?before=` und der kleinsten `number` der letzten Antwort. `changed_at` zählt Millisekunden seit 1970. Sperren stehen nicht darin.

## Daten

Alles Dauerhafte liegt im Container unter `/data`, im Docker-Volume `event-planner_data`. Es bleibt bei Neustarts, Updates und `docker compose down` erhalten.

**Vorsicht:** `docker compose down --volumes` löscht alle Daten. Automatische Backups gibt es noch nicht (#20).

Statt des Volumes geht auch ein eigener Ordner. Der Server läuft als Nutzer 65532, nicht als root. Dieser Nutzer muss dort schreiben dürfen, unter Linux zum Beispiel so:

```sh
sudo install -d -o 65532 -g 65532 /srv/event-planner
```

Der Ordner muss auf einem lokalen Laufwerk liegen. Auf Netzlaufwerken kann die Datenbank kaputtgehen.

## Einstellungen

Diese Werte liest `compose.yaml` aus der Umgebung oder aus einer Datei `.env` daneben:

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_PUBLISH` | Adresse und Port auf dem Rechner | `127.0.0.1:8080` |
| `EP_LOG` | Protokoll: `error`, `warn`, `info` oder `debug` | `info` |

Ohne Docker, zum Beispiel beim Entwickeln, liest das Programm diese Variablen:

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_DATA_DIR` | Datenverzeichnis, muss schon vorhanden sein | Pflicht |
| `EP_LISTEN` | IP-Adresse und Port | `127.0.0.1:8080` |
| `EP_LOG` | wie oben | `info` |

```sh
mkdir -p target/data
EP_DATA_DIR=target/data cargo run --package ep-server
```

## Von anderen Geräten erreichen

Der Server verschlüsselt nicht selbst. Deshalb ist er ohne weitere Einstellung nur vom eigenen Rechner aus erreichbar. Für den Zugriff von außen gehört ein Proxy davor, der HTTPS übernimmt, zum Beispiel Caddy, nginx oder Traefik. Er läuft auf demselben Rechner und leitet an `127.0.0.1:8080` weiter. Der Proxy muss auch WebSockets durchlassen, sonst geht der Abgleich nicht. Bei nginx braucht das eine eigene Einstellung (`Upgrade` und `Connection`).

Mit `EP_PUBLISH=0.0.0.0:8080` nimmt der Server Anfragen aus dem ganzen Netz an, unverschlüsselt. Nutze das nur zum Testen in einem Netz, dem du vertraust.

## Zustand prüfen

`GET /health` braucht keine Anmeldung.

| Antwort | Bedeutung |
| --- | --- |
| `200`, „bereit“ | Server und Datenbank antworten. |
| `503`, „nicht bereit“ | Der Server läuft, erreicht aber seine Datenbank nicht. Der Grund steht im Protokoll. |

Docker fragt das alle 30 Sekunden ab und zeigt das Ergebnis mit `docker compose ps`. Ob noch Speicherplatz frei ist, prüft die Abfrage nicht.

## Beenden

Beim Stoppsignal nimmt der Server keine neuen Anfragen an. Laufende bekommen noch 6 Sekunden, dann schließt er die Datenbank. Gespeicherte Änderungen überstehen auch einen Absturz.

## Container testen

```sh
docker compose build
scripts/test-container.sh
```

Das Skript nutzt ein eigenes Volume und lässt deine Daten in Ruhe. GitHub führt es bei jedem Pull Request aus.
