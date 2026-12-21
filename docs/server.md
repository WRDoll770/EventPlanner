# Server betreiben

> **Stand:** Der Server startet, legt seine Datenbank an und meldet, ob er bereit ist. Anmeldung, Projekte und Abgleich fehlen noch.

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
| Neue Version holen | `git pull`, danach `docker compose up --build --detach` |

Nach einem Neustart des Rechners startet der Server von selbst wieder, außer du hast ihn beendet.

## Daten

Alles Dauerhafte liegt im Container unter `/data`, im Docker-Volume `event-planner_data`. Es bleibt bei Neustarts, Updates und `docker compose down` erhalten.

**Vorsicht:** `docker compose down --volumes` löscht alle Daten. Automatische Backups entstehen erst, wenn du sie einrichtest, siehe [Backups](backup.md).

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
| `EP_BACKUP_…` | Backups, siehe [Backups](backup.md#einstellungen) | aus |

Ohne Docker, zum Beispiel beim Entwickeln, liest das Programm diese Variablen:

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_DATA_DIR` | Datenverzeichnis, muss schon vorhanden sein | Pflicht |
| `EP_LISTEN` | IP-Adresse und Port | `127.0.0.1:8080` |
| `EP_LOG` | wie oben | `info` |
| `EP_BACKUP_DIR` | Ordner für Backups, nötig zusammen mit `EP_BACKUP_KEY` | keiner |
| `EP_BACKUP_KEY`, `EP_BACKUP_TIME`, `EP_BACKUP_KEEP_DAYS` | wie unter [Backups](backup.md#einstellungen) | aus |

```sh
mkdir -p target/data
EP_DATA_DIR=target/data cargo run --package ep-server
```

## Von anderen Geräten erreichen

Der Server verschlüsselt nicht selbst. Deshalb ist er ohne weitere Einstellung nur vom eigenen Rechner aus erreichbar. Für den Zugriff von außen gehört ein Proxy davor, der HTTPS übernimmt, zum Beispiel Caddy, nginx oder Traefik. Er läuft auf demselben Rechner und leitet an `127.0.0.1:8080` weiter.

Mit `EP_PUBLISH=0.0.0.0:8080` nimmt der Server Anfragen aus dem ganzen Netz an, unverschlüsselt. Nutze das nur zum Testen in einem Netz, dem du vertraust.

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
```

Das Skript nutzt ein eigenes Volume und lässt deine Daten in Ruhe. GitHub führt es bei jedem Pull Request aus.
