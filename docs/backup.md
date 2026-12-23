# Backups

Der Server sichert jede Nacht und vor jedem Update die Datenbank, alle Dateien und seine Schlüssel. Jedes Backup ist verschlüsselt und wird gleich danach testweise eingelesen. Erst dann gilt es als fertig.

**Ohne Einrichtung gibt es keine Backups.** Das dauert wenige Minuten.

## Einrichten

1. Schlüssel erzeugen:

   ```sh
   docker compose run --rm server backup-key
   ```

2. Den Schlüssel **außerhalb des Servers** aufbewahren, siehe unten.

3. Neben `compose.yaml` eine Datei `.env` anlegen, die nur du lesen darfst:

   ```sh
   EP_BACKUP_KEY=AGE-SECRET-KEY-PQ-1…
   EP_BACKUP_TARGET=/mnt/backup/event-planner
   ```

   `EP_BACKUP_TARGET` ist ein Ordner auf dem Rechner. Er muss vorher da sein, und Nutzer 65532 muss dort schreiben dürfen:

   ```sh
   sudo install -d -o 65532 -g 65532 /mnt/backup/event-planner
   ```

4. Server neu starten und auf das erste Backup warten. Es beginnt sofort.

   ```sh
   docker compose up --detach
   docker compose logs --follow
   ```

   Im Protokoll steht dann „Das Backup … ist fertig und geprüft“.

### Wohin mit den Backups?

Am besten auf ein anderes Gerät, zum Beispiel ein eingebundenes Netzlaufwerk. Ohne `EP_BACKUP_TARGET` landen sie im Docker-Volume `event-planner_backups` auf derselben Festplatte. Geht sie kaputt, sind Daten und Backups weg.

Ganz ohne eigenen Ordner geht es auch: siehe [Nur in Google Drive](#nur-in-google-drive).

### Wohin mit dem Schlüssel?

**Ohne den Schlüssel lässt sich kein Backup öffnen, auch nicht von uns.** Bewahre ihn an zwei Orten auf, zum Beispiel im Passwortmanager und ausgedruckt im Tresor. Er darf nicht nur auf dem Server liegen und nicht bei den Backups. Wer beides hat, kann alles lesen.

Neuer Schlüssel: Erzeuge ihn wie oben und trage ihn ein. Ältere Backups brauchen weiter den alten. Bewahre ihn auf, bis sie gelöscht sind.

## Einstellungen

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_BACKUP_KEY` | Schlüssel, schaltet Backups ein | keine Backups |
| `EP_BACKUP_TARGET` | Ordner auf dem Rechner, nur mit Docker | Docker-Volume |
| `EP_BACKUP_DIR` | Ordner aus Sicht des Servers. Leer heißt: nur in Google Drive | mit Docker Compose `/backups`, sonst nur in Google Drive |
| `EP_BACKUP_TIME` | Uhrzeit in UTC. In Deutschland ist es eine Stunde später, im Sommer zwei. | `02:00` |
| `EP_BACKUP_KEEP_DAYS` | So viele Tage bleiben Backups liegen | `14` |

Ältere Backups entfernt der Server, sobald ein neues fertig ist. Die drei neuesten bleiben immer.

Jedes Backup enthält alles und steht für sich. Rechne also mit bis zu 15-mal so viel Platz, wie Datenbank und Dateien belegen. Dazu kommen Backups vor Updates.

## In Google Drive

Der Server kann Backups in Google Drive ablegen, zusätzlich zum Ordner oder nur dort. Geht der Rechner samt Laufwerk kaputt, sind sie dort noch da. In jedem Fall braucht er zuerst einen Schlüssel, also `EP_BACKUP_KEY`.

Google sieht nur verschlüsselte Dateien. **Lege den Schlüssel deshalb nicht ins selbe Drive.** Der Event Planner sieht in deinem Drive nur, was er selbst hochgeladen hat.

### Verbinden

Alles Nötige steht auch auf der Website unter „Personen“ → „Backups“. Dort findest du die Weiterleitungs-URI zum Kopieren.

1. In der [Google Cloud](https://console.cloud.google.com) ein Projekt anlegen und darin die „Google Drive API“ aktivieren.
2. „Google Auth Platform“ einrichten: Name der App, deine E-Mail-Adresse, Zielgruppe „Extern“.
3. Unter „Branding“ Startseite, Link zur Datenschutzerklärung und deine Domain als autorisierte Domain eintragen. Ohne das klappt der nächste Schritt nicht.
4. Unter „Zielgruppe“ auf „App veröffentlichen“ klicken. Bleibt die App auf „Test“, endet die Verbindung nach sieben Tagen.
5. Unter „Clients“ einen Client vom Typ „Webanwendung“ anlegen und die Weiterleitungs-URI eintragen. Sie lautet `https://<deine Adresse>/api/backups/drive/callback`.
6. Client-ID und Clientschlüssel auf der Website eintragen und auf „Mit Google verbinden“ klicken.

Danach geht das neueste Backup gleich hoch. Das Verbinden geht nur im Browser, nicht in der Desktop-App. Google verlangt eine Adresse mit HTTPS und einem richtigen Domainnamen. Nur `localhost` geht auch ohne.

Der Server braucht Zugriff auf `oauth2.googleapis.com` und `www.googleapis.com`, jeweils Port 443.

### Nur in Google Drive

Dafür brauchst du weder einen Ordner noch ein eigenes Volume:

- **Docker Compose:** In `.env` die Zeile `EP_BACKUP_DIR=` eintragen, also mit leerem Wert.
- **Kubernetes und andere:** `EP_BACKUP_KEY` setzen und `EP_BACKUP_DIR` weglassen.

Zur eingestellten Zeit erstellt der Server ein Backup, prüft es, lädt es hoch und löscht es bei sich. So lange liegt es verschlüsselt im Datenverzeichnis unter `backup-outbox`. Dort muss genug Platz für ein Backup und eine Kopie der Datenbank sein.

- **Scheitert das Hochladen,** bleibt dieses eine Backup liegen und geht beim nächsten Versuch hoch.
- **Vor einem Update** entsteht auch hier zuerst ein Backup. Es geht hoch, sobald der Server wieder läuft. So startet er auch, wenn Google gerade nicht erreichbar ist.
- **Ist Google Drive nicht verbunden oder angehalten, gibt es keine neuen Backups,** nur das eine vor einem Update. Es bleibt dann auf dem Server. Admins sehen auf der Website einen Hinweis, wenn nichts verbunden ist oder seit über zwei Tagen ein geplantes Backup fehlt.
- `EP_BACKUP_TIME` und `EP_BACKUP_KEEP_DAYS` gelten hier nicht. Zeit und Anzahl stellst du auf der Website ein.

### Zeiten und Anzahl

| Einstellung | Am Anfang |
| --- | --- |
| Uhrzeit und Wochentage | jeden Tag um 04:00 Uhr |
| Zeitzone | `Europe/Berlin`, Sommerzeit wird beachtet |
| So viele Backups bleiben in Drive, 1 bis 365 | 7 |

Hochgeladen wird immer das neueste fertige Backup, jedes nur einmal. Gibt es einen Ordner für Backups, bestimmt weiter `EP_BACKUP_TIME`, wann sie entstehen. Ältere Backups löscht der Server in Drive endgültig, ohne Papierkorb, aber erst wenn das neue vollständig angekommen ist. Platz brauchst du also für ein Backup mehr als eingestellt. Andere Dateien rührt er nicht an.

Bricht die Verbindung ab, macht der Server dort weiter, wo er war. Klappt es gar nicht, versucht er es nach einer Stunde wieder. Admins sehen dann oben auf der Website einen Hinweis.

„Trennen“ löscht nach einer Rückfrage die Verbindung auf dem Server und widerruft den Zugriff bei Google. Die Backups in Drive bleiben liegen.

**Google beendet dabei den Zugriff für alle Server, die dasselbe Projekt in der Google Cloud nutzen.** Auch sie laden dann nichts mehr hoch, bis jemand sie neu verbindet. Dasselbe passiert, wenn du eine andere Client-ID einträgst. Nur nach dem Wiederherstellen eines Backups ist es anders: Solange das Hochladen dort angehalten ist, vergisst der Server nur seine eigene Verbindung.

### Aus Google Drive wiederherstellen

1. Auf einem neuen Rechner zuerst den Server mit demselben `EP_BACKUP_KEY` einrichten und auf der Website mit demselben Google-Konto und derselben Client-ID verbinden. Er legt dabei in Drive einen eigenen Ordner mit einem fast leeren Backup an. Das kannst du später löschen.
2. Server beenden: `docker compose down`
3. Alle Backups in Drive anzeigen:

   ```sh
   docker compose run --rm server restore
   ```

4. Eines davon einspielen. Der Name genügt, der Server lädt es selbst herunter:

   ```sh
   docker compose run --rm server restore event-planner-2026-12-21T02-00-00Z.tar.age
   ```

5. Server starten: `docker compose up --detach`

In Kubernetes setzt du das Deployment auf null Replikate und startest denselben Container einmal als Job, mit demselben Volume und denselben Variablen und mit `args: ["restore", "<Name>"]`. Nimm `restartPolicy: Never` und `backoffLimit: 0`, sonst spielt er das Backup womöglich mehrmals ein.

Im Datenverzeichnis muss Platz für das Backup, seinen Inhalt und die bisherigen Daten sein. Geht der Weg über Google nicht, lade die Datei im Browser herunter, lege sie in einen Ordner, den der Server lesen darf, und gib `restore` den ganzen Pfad.

Nach jedem Wiederherstellen ist das Hochladen angehalten. Sonst würden ein Testserver und der richtige Server in denselben Ordner schreiben und dort Backups löschen. Klick nur auf dem Server auf „Fortsetzen“, mit dem ihr arbeitet.

### Zur Probe auf einem anderen Rechner

So bleibt der richtige Server unberührt:

1. Den Testserver wie oben einrichten, verbinden und das Backup einspielen. Nimm dafür dasselbe Google-Konto und dieselbe Client-ID. Die Weiterleitungs-URI des Testservers kommt in der Google Cloud zusätzlich dazu, zum Beispiel `http://localhost:8080/api/backups/drive/callback`.
2. Den Testserver danach **ohne `EP_BACKUP_KEY`** starten. So erreicht er Google Drive nicht.
3. Mit dem lokalen Admin des richtigen Servers anmelden, denn Keycloak kennt die neue Adresse nicht.
4. Zum Schluss `docker compose down --volumes` ausführen, denn der Testserver enthält echte Daten. In Drive kannst du den Ordner löschen, den er beim Verbinden angelegt hat.

Klick auf dem Testserver **vor** dem Einspielen nicht auf „Trennen“, das träfe auch den richtigen Server. Öffne ihn nur im Browser und nicht mit den Apps, denn er gibt sich danach als der richtige aus. Gibt es einen zweiten Hauptserver, darf der Testserver ihn nicht erreichen.

### Wo stehen die Zugangsdaten?

Client-Secret und Verbindung stehen unverschlüsselt in `google-drive.json` im Datenverzeichnis, lesbar nur für den Server. Die Datei ist auch in jedem Backup, dort verschlüsselt. An Server 2 geht sie nicht.

## Wiederherstellen

1. Server beenden: `docker compose down`
2. Vorhandene Backups anzeigen:

   ```sh
   docker compose run --rm server restore
   ```

3. Eines davon einspielen:

   ```sh
   docker compose run --rm server restore /backups/event-planner-2026-12-21T02-00-00Z.tar.age
   ```

4. Server starten: `docker compose up --detach`

Das Backup wird zuerst ganz geprüft. Ist es beschädigt oder passt der Schlüssel nicht, bleiben die vorhandenen Daten, wie sie sind. Sonst kommen sie in einen Ordner `replaced-…` im Datenverzeichnis. Dafür muss dort genug Platz sein. Lösche den Ordner, wenn alles stimmt, denn er enthält unverschlüsselte Daten:

```sh
docker run --rm --volume event-planner_data:/data busybox sh -c 'rm -r /data/replaced-*'
```

Auf einem neuen Rechner richtest du zuerst den Server nach [Server betreiben](server.md) ein, mit demselben Schlüssel und Ordner in `.env`. Dann geht es weiter wie oben.

**Was fehlt danach?** Zuerst alles, was nach dem Backup dazukam. Das meiste holen die Geräte und Server 2 von selbst zurück:

- **Alle müssen sich neu anmelden.** Sitzungen aus dem Backup gelten nicht mehr.
- **Änderungen und Entscheidungen kommen zurück.** Sobald sich ein Gerät wieder verbindet, vergleicht es seinen Stand mit dem Server und schickt, was dort fehlt. Das gilt auch für Einträge anderer Personen, die es schon bekommen hatte. Server 2 macht dasselbe. Der Server nimmt nur an, was er selbst früher bestätigt hatte oder was er wie jede neue Änderung prüfen kann.
- **Dateien holt der Server von Server 2**, falls es einen gibt. Dazu gehören auch frühere Fassungen. Große Dateien brauchen etwas Zeit. Wie viele noch kommen, zeigt [`second.returning_files`](ZWEITER-SERVER.md#zustand).
- **Endgültig weg ist, was kein Gerät und auch Server 2 nicht mehr hat.** Lass deshalb nach dem Wiederherstellen alle Geräte einmal verbinden, auch die selten benutzten.

Das kommt nicht von selbst zurück:

- **Konten, Rechte, Sperren und App-Passwörter** sind so, wie sie im Backup stehen. Prüfe gleich, ob seitdem jemand gesperrt wurde, ein Recht verloren oder ein Passwort geändert hat, und hole das nach. Neuere Konten legst du neu an. Was solche Personen geschrieben haben, bleibt erhalten, aber ohne ihren Namen.
- **Dateien** aus der Zeit nach dem Backup fehlen, wenn du keinen zweiten Hauptserver hast oder sie dort noch nicht angekommen waren. Angefangene Übertragungen beginnen von vorn.

Springt Server 2 gerade für Server 1 ein, enthält sein Backup das nicht, was er in dieser Zeit angenommen hat. Diese Änderungen liegen noch auf den Geräten.

Hast du zwei Hauptserver und stammt das Backup von Server 1 aus der Zeit vor dem Verbinden? Dann gleichen die Geräte erst wieder ab, wenn du Server 1 [die Adresse von Server 2 nennst](ZWEITER-SERVER.md#nach-einem-backup-aus-der-zeit-vor-dem-verbinden). Bei neueren Backups geht das von selbst.

Probiere das Wiederherstellen ab und zu auf einem anderen Rechner aus. Nur so weißt du, dass auch der aufbewahrte Schlüssel stimmt.

## Wenn etwas nicht klappt

Admins sehen auf der Website oben einen Hinweis, wenn Backups nicht eingerichtet sind, das letzte gescheitert oder älter als zwei Tage ist oder Dateien auf dem Server beschädigt sind. Er verschwindet mit dem nächsten guten Backup. Nach einem Neustart zeigt er beschädigte Dateien erst wieder, wenn das nächste Backup fertig ist.

Alle Fehler stehen auch im Protokoll. Ältere Backups bleiben dabei immer erhalten, und nach einer Stunde folgt der nächste Versuch.

| Meldung | Was tun? |
| --- | --- |
| „Der Speicherplatz reicht nicht“ | Platz schaffen oder `EP_BACKUP_KEEP_DAYS` verkleinern. Liegt der genannte Pfad unter `/data`, fehlt der Platz beim Server selbst. |
| „Den Ordner für Backups … gibt es nicht“ | Prüfen, ob das Laufwerk verbunden ist. |
| „Der Schlüssel passt nicht zu diesem Backup“ | Den Schlüssel eintragen, der beim Erstellen galt. |
| „Das Backup ist beschädigt“ | Ein anderes Backup nehmen. Kommt das bei neuen Backups vor, das Laufwerk prüfen. |
| „Der Inhalt … ist auf dem Server beschädigt“ | Die Festplatte des Servers prüfen. Der gute Stand liegt vermutlich noch in einem älteren Backup. Bis zur Reparatur löscht der Server keine alten Backups. |
| „Ohne Backup vor dem Update startet der Server nicht“ | Den genannten Grund beheben. Zur Not `EP_BACKUP_KEY` leer lassen, dann startet er ohne Backup. |
| „Google ist vom Server aus nicht erreichbar“ | Die beiden Adressen oben in der Firewall erlauben. |
| „Google erlaubt den Zugriff nicht mehr“ | Neu verbinden. Passiert es nach sieben Tagen wieder, die App in der Google Cloud veröffentlichen. |
| „Der Speicherplatz bei Google reicht nicht“ | Platz schaffen oder weniger Backups in Drive lassen. |
| „Dieser Server ist nicht mit Google Drive verbunden“ | Auf der Website verbinden, dann `restore` wiederholen. |
| „redirect_uri_mismatch“ auf der Seite von Google | Die Weiterleitungs-URI im Client genau so eintragen, wie die Website sie zeigt. |
| „Eine Wiederherstellung wurde unterbrochen“ | Das Einspielen aus Schritt 3 wiederholen. |

Vor einem Update dauert der Start so lange wie ein Backup. Docker zeigt den Server in dieser Zeit womöglich als „unhealthy“ an. Das vergeht von selbst.

## Ohne den Event Planner öffnen

Ein Backup ist ein `tar`-Archiv, verschlüsselt mit [age](https://age-encryption.org) ab Version 1.3. Liegt der Schlüssel in der Datei `key.txt`, geht es so:

```sh
mkdir inhalt
age --decrypt --identity key.txt event-planner-2026-12-21T02-00-00Z.tar.age | tar -x -C inhalt
```

Das Ergebnis ist ein vollständiges Datenverzeichnis. `event-planner-checksums.b3` enthält die Prüfsummen aller Dateien, vergleichen lassen sie sich mit `b3sum --check`.

## Für die Entwicklung

- Ein Backup enthält alles aus dem Datenverzeichnis, auch neue Ordner und Dateien. Eine weitere SQLite-Datenbank bräuchte aber eine eigene Behandlung wie die vorhandene.
- Neue Dateien dort bitte in einem Schritt ersetzen (schreiben, dann umbenennen), damit das Backup keine halben sichert.
- Verweise (Symlinks) lehnt das Backup ab, statt sie still auszulassen.
