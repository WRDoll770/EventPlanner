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

### Wohin mit dem Schlüssel?

**Ohne den Schlüssel lässt sich kein Backup öffnen, auch nicht von uns.** Bewahre ihn an zwei Orten auf, zum Beispiel im Passwortmanager und ausgedruckt im Tresor. Er darf nicht nur auf dem Server liegen und nicht bei den Backups. Wer beides hat, kann alles lesen.

Neuer Schlüssel: Erzeuge ihn wie oben und trage ihn ein. Ältere Backups brauchen weiter den alten. Bewahre ihn auf, bis sie gelöscht sind.

## Einstellungen

| Variable | Bedeutung | Ohne Angabe |
| --- | --- | --- |
| `EP_BACKUP_KEY` | Schlüssel, schaltet Backups ein | keine Backups |
| `EP_BACKUP_TARGET` | Ordner auf dem Rechner, nur mit Docker | Docker-Volume |
| `EP_BACKUP_TIME` | Uhrzeit in UTC. In Deutschland ist es eine Stunde später, im Sommer zwei. | `02:00` |
| `EP_BACKUP_KEEP_DAYS` | So viele Tage bleiben Backups liegen | `14` |

Ältere Backups entfernt der Server, sobald ein neues fertig ist. Die drei neuesten bleiben immer.

Jedes Backup enthält alles und steht für sich. Rechne also mit bis zu 15-mal so viel Platz, wie Datenbank und Dateien belegen. Dazu kommen Backups vor Updates.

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
