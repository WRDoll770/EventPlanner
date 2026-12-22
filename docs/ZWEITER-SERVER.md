# Zweiter Hauptserver

> **Stand:** Server 2 lässt sich verbinden und hält eine laufende Kopie (#80). Weiterleiten, Einspringen und Rollentausch kommen mit #81, die Seite zum Verwalten und das Trennen mit #82, der Wechsel in den Apps mit #83.

Was die beiden Server dürfen und warum, steht in [ARCHITEKTUR.md](ARCHITEKTUR.md#zwei-hauptserver).

## Verbinden

Du brauchst einen neuen, leeren Server unter einer eigenen Adresse mit HTTPS. Richte ihn **nicht** ein. In seinem Protokoll steht der Einmalcode:

```sh
docker compose logs | grep Einmalcode
```

Dann schickt ein Admin diese Anfrage an Server 1:

`POST /api/main-servers/second`

```json
{
  "address": "https://s2.example.com",
  "code": "ABCDE-FGHJK-LMNPQ-RSTUV",
  "own_address": "https://s1.example.com"
}
```

`own_address` ist die Adresse von Server 1 selbst. Beide Adressen stehen danach in der Serverliste.

Bricht das Verbinden ab, geht dieselbe Anfrage noch einmal. Server 2 nimmt den Code an, bis die Konten von Server 1 angekommen sind. Nach einem Neustart steht ein neuer im Protokoll.

## Nach einem Backup aus der Zeit vor dem Verbinden

Dann kennt Server 1 seinen zweiten nicht mehr. Die Geräte gleichen nicht mit ihm ab und melden, dass er nicht mehr der Hauptserver ist oder ein altes Backup eingespielt hat. Ein Admin schickt deshalb einmal diese Anfrage an Server 1:

`POST /api/main-servers/second/reconnect`

```json
{ "address": "https://s2.example.com" }
```

Ein Einmalcode ist nicht nötig. Server 2 erkennt Server 1 an seinem Schlüssel, der im Backup steht. Server 1 bekommt die verlorenen Serverlisten zurück und übernimmt sie nur, wenn alle Bedingungen stimmen:

- Die älteste hat er früher selbst unterschrieben, und jede weitere stammt von einem Server aus der Liste davor.
- Nach der neuesten ist er selbst Server 1 und der andere Server 2.

Wurde Server 2 inzwischen befördert, bleibt der alte Server 1 deshalb abgelöst. Danach holen Geräte und Server 2 alles zurück, was ihm fehlt.

**Nicht neu verbinden:** Wer stattdessen einen anderen, leeren Server als Server 2 verbindet, vergibt dieselbe Nummer für eine zweite Serverliste. Der alte Server 2 lässt sich danach nicht mehr zurückholen.

## Zustand

`GET /api/main-servers` zeigt Admins, wie es um die Kopie steht:

| Angabe | Bedeutung |
| --- | --- |
| `first` | Adresse von Server 1, leer ohne zweiten Server |
| `second.address` | Adresse von Server 2 |
| `second.is_connected` | Sind beide gerade verbunden? |
| `second.is_complete` | Hat Server 2 gerade alles? |
| `second.missing_changes` | So viele Änderungen fehlen ihm. Leer, wenn er sich seit dem Start von Server 1 nicht gemeldet hat. |
| `second.missing_files` | So viele Dateien fehlen ihm, soweit bekannt |
| `second.returning_files` | So viele Dateien holt sich Server 1 gerade von ihm zurück |
| `second.problem` | Warum die Verbindung getrennt ist oder eine Datei nicht ankommt |

## Was Server 2 bekommt

| Daten | Wie |
| --- | --- |
| Änderungen und Entscheidungen | einzeln, mit den Unterschriften von Gerät und Server 1. Server 2 prüft die von Server 1. |
| Konten, Passwort-Hashes, App-Passwörter, Rechte und ihr Protokoll, Anmeldungen, Schlüssel der Geräte | nach jeder Änderung ganz, Server 2 ersetzt seine in einem Schritt |
| Einstellungen für die Anmeldung über Keycloak | zusammen mit den Konten. Der Schlüssel zum Client-Secret kommt zusätzlich verschlüsselt mit. |
| Dateien | jeder Inhalt einmal, in Stücken von 256 KiB |
| Serverlisten | alle, auch ältere. Geräte brauchen verpasste der Reihe nach. |

Seinen geheimen Schlüssel gibt kein Server heraus. Passwörter kennt auch Server 1 nur als Hash, Sitzungen nur als Prüfsumme.

Das Client-Secret liegt auf beiden Servern verschlüsselt in der Datenbank. Den Schlüssel dazu, die Datei `oidc-secret.key`, verschlüsselt Server 1 für jede Verbindung neu. Öffnen kann ihn nur Server 2, auch der Proxy davor nicht. Kopierte Einstellungen gelten auf Server 2 ohne Neustart. Bei Keycloak nachfragen darf weiter nur Server 1.

Änderungen gehen vor: Zwischen zwei Stücken einer großen Datei kommt alles Neue zuerst dran.

Eine neue Tabelle in der Datenbank gehört in `COPIED` oder `NOT_COPIED` in `crates/ep-store/src/server_copy.rs`. Ein Test schlägt an, wenn das jemand vergisst. Änderungen an kopierten Tabellen bemerkt die Datenbank selbst.

## Ablauf

Server 1 baut die Verbindung zu `/api/peer` auf Server 2 auf. Alles läuft als JSON über einen WebSocket, nur Dateien als Bytes. Die Nachrichten stehen in `crates/ep-sync/src/peer`.

1. `hello` und `welcome`: Versionen, Schlüssel und Zufallswerte. Dazu nennt Server 2 einen Schlüssel, mit dem Server 1 Geheimnisse nur für diese Verbindung verschlüsselt. Server 2 unterschreibt alles zusammen.
2. Server 1 prüft Schlüssel und Unterschrift. Passt etwas nicht, trennt er, bevor er mehr verschickt als seinen öffentlichen Schlüssel.
3. `proof`: Server 1 unterschreibt dasselbe. Server 2 lässt nur den Server 1 aus seiner Serverliste herein.
4. `ready`: Server 2 nennt seine Serverlisten, die letzte Bestätigung, die er hat, und den Datenstand, zu dem sie gehört.
5. Server 1 vergleicht die Listen, schickt fehlende und danach alles, was Server 2 noch nicht hat.

6. Fehlen Server 1 Dateien, auf die seine Einträge verweisen, fragt er Server 2 danach (`files_wanted`). Was es dort gibt, holt er Stück für Stück (`part_wanted`), auch frühere Fassungen.

Beim ersten Verbinden kennt noch keiner den Schlüssel des anderen. Dann beweisen sich beide, dass sie den Einmalcode kennen, ohne ihn zu verschicken. In den Beweis gehen beide Schlüssel ein. Deshalb kann sich niemand dazwischensetzen.

Unverschlüsselt verbindet sich Server 1 nur mit dem eigenen Rechner.

## Wenn etwas dazwischenkommt

- **Verbindung weg oder Server 2 aus:** Server 1 arbeitet normal weiter und versucht es immer wieder, höchstens alle 30 Sekunden. Danach kommt nur, was fehlt. Angefangene Dateien gehen dort weiter, wo sie aufgehört haben.
- **Zwei Verbindungen gleichzeitig:** Nur die neueste darf auf Server 2 schreiben.
- **Server 1 hat ein Backup eingespielt:** Server 2 merkt das am neuen Datenstand, holt sich alles von vorn und schickt danach zurück, was Server 1 fehlt. Der prüft es wie bei den Geräten, siehe [ABGLEICH.md](ABGLEICH.md#nach-dem-einspielen-eines-backups). Danach holt sich Server 1 die Dateien, die ihm fehlen. Bricht das ab, geht es an derselben Stelle weiter. Was nicht zur Prüfsumme passt, nimmt er nicht an und meldet es bei `problem`. Konten und Rechte gelten so, wie sie im Backup stehen.
- **Die Serverliste im Backup ist veraltet:** Server 1 übernimmt die neueren Listen von Server 2, wenn er danach immer noch Server 1 ist. Weiß er nach dem Backup nichts mehr von Server 2, muss ihm ein Admin [dessen Adresse nennen](#nach-einem-backup-aus-der-zeit-vor-dem-verbinden).
- **Server 2 hat ein Backup eingespielt:** Er bekommt, was ihm seitdem fehlt.
- **Verschiedene Serverlisten mit derselben Nummer:** Server 1 überträgt nichts mehr und meldet es bei `problem`. Entscheiden muss ein Admin.
- **Eine Datei ist auf Server 1 beschädigt:** Sie wird übersprungen und gemeldet, alle anderen kommen an.
- **Verschiedene Versionen:** Unterscheidet sich der Aufbau der Datenbanken oder das Protokoll, ruht die Kopie, bis beide Server aktualisiert sind.

## Grenzen

- Server 2 beantwortet bisher nur `/health` und die Verbindung von Server 1. Alles andere lehnt er mit `503` und der Adresse von Server 1 ab. Sonst überschriebe die nächste Übertragung, was dort jemand ändert.
- Trennen lässt sich Server 2 noch nicht (#82).
- Startwerte aus `EP_OIDC_…` überträgt Server 1 nicht. Sie gelten nur, solange niemand Einstellungen für Keycloak gespeichert hat. Trag sie bis dahin auf beiden Servern ein.
- Nicht mehr verwendete Dateien räumt jeder Server für sich auf. Auf Server 2 kann das einige Tage später sein.
- Die [Grenzen für Dateien](server.md#einstellungen) müssen auf beiden Servern gleich sein. Ist Server 2 kleiner eingestellt, kommen große Dateien dort nicht an.
- HTTPS endet wie bei den Geräten am Proxy vor Server 2. Zwischen Proxy und Server müssen die Daten auf demselben Rechner bleiben.

## Testen

```sh
cargo test -p ep-server --test two_servers --test restored_server
docker compose build
scripts/test-two-servers.sh
```

Der erste Befehl trennt die Leitung zwischen zwei Servern an vielen Stellen und spielt Backups ein. Das Skript startet zwei Container, lässt beide mitten in einer Datei abstürzen und vergleicht danach alle Daten.
