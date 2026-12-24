# Zweiter Hauptserver

> **Stand:** Server 2 hält eine laufende Kopie (#80), leitet weiter, springt ein und kann die Rolle tauschen (#81). Desktop-Apps und Website wechseln von selbst zwischen beiden (#83). Admins verwalten beide unter „Personen“ → „Hauptserver“ (#82). **Aktualisiere vor einem Tausch oder einer Beförderung alle Apps:** Ältere kennen nur einen Hauptserver und gleichen mit einem neuen Server 1 nicht ab.

Was die beiden Server dürfen und warum, steht in [ARCHITEKTUR.md](ARCHITEKTUR.md#zwei-hauptserver).

## Verbinden

Du brauchst einen neuen, leeren Server unter einer eigenen Adresse mit HTTPS. Er nutzt dasselbe Image wie Server 1. In seinem Protokoll steht der Einmalcode:

```sh
docker compose logs | grep Einmalcode
```

1. Öffne die Adresse des neuen Servers im Browser und wähl „Als zweiten Server verwenden“.
2. Trag den Einmalcode und die Adresse von Server 1 ein. Der neue Server fragt dort an und zeigt danach eine Zahl mit sechs Ziffern.
3. Öffne auf Server 1 als Admin „Personen“ → „Hauptserver“, tipp diese Zahl bei der Anfrage ein und bestätige.

Danach tauschen beide ihre Schlüssel aus, und die Kopie beginnt. Alles läuft über HTTPS.

**Warum die Zahl?** Eine Anfrage kann jeder stellen, ohne Anmeldung, und jede beliebige Adresse nennen. Server 1 würfelt für jede Anfrage eine eigene Zahl und nennt sie nur dem, der fragt. Auf der Seite des Admins steht sie nicht. Wer sie abtippt, hat also wirklich den eigenen neuen Server vor sich. Zeigt der keine passende Zahl, lehn die Anfrage ab.

- Den Einmalcode schickt der neue Server nicht weiter. Für jede Anfrage erfindet er ein eigenes Geheimnis, mit dem sich beide beim Verbinden ausweisen. Abbrechen macht es ungültig.
- Eine Anfrage verfällt nach zehn Minuten, in denen die Seite des neuen Servers nicht mehr nachfragt. Höchstens fünf warten gleichzeitig. Blockiert sie jemand absichtlich, geht der Weg mit dem Einmalcode weiter.
- Startet Server 1 zwischendurch neu, fragt die Seite von selbst wieder an und zeigt eine neue Zahl. Startet der neue Server neu, gilt ein neuer Einmalcode.

| Anfrage | Wo | Wer | Was |
| --- | --- | --- | --- |
| `POST /api/setup/second` | neuer Server | wer den Einmalcode hat | fragt Server 1 (`code`, `first_address`, `own_address`) und danach jedes Mal nach. Antwortet mit `state`: `waiting` samt `number` oder `declined` |
| `POST /api/setup/second/cancel` | neuer Server | wer den Einmalcode hat | macht die Anfrage ungültig (`code`) |
| `POST /api/main-servers/requests` | Server 1 | alle | damit fragt der neue Server an (`address`, `first_address`, `secret`) |
| `POST /api/main-servers/requests/accept` | Server 1 | Admins | verbindet ihn (`request`, `number`) |
| `POST /api/main-servers/requests/decline` | Server 1 | Admins | lehnt ab (`request`) |

Offene Anfragen stehen in `GET /api/main-servers` unter `requests`.

### Alles auf Server 1 eintragen

Das geht auch ohne Anfrage. Richte den neuen Server dafür **nicht** ein. Dann trägt ein Admin auf Server 1 unter „Personen“ → „Hauptserver“ → „Lieber alles hier eintragen?“ die Adresse und den Einmalcode ein. Die Seite schickt diese Anfrage:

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

Dann kennt Server 1 seinen zweiten nicht mehr. Die Geräte gleichen nicht mit ihm ab und melden, dass er nicht mehr der Hauptserver ist oder ein altes Backup eingespielt hat. Ein Admin öffnet deshalb auf Server 1 die Seite „Hauptserver“ und trägt unter „Nach einem Backup fehlt Server 2 hier?“ die Adresse von Server 2 ein. Die Seite geht auch, während der Abgleich gestört ist. Sie schickt diese Anfrage:

`POST /api/main-servers/second/reconnect`

```json
{ "address": "https://s2.example.com" }
```

Ein Einmalcode ist nicht nötig. Server 2 erkennt Server 1 an seinem Schlüssel, der im Backup steht. Server 1 bekommt die verlorenen Serverlisten zurück und übernimmt sie nur, wenn alle Bedingungen stimmen:

- Die älteste hat er früher selbst unterschrieben, und jede weitere stammt von einem Server aus der Liste davor.
- Nach der neuesten ist er selbst Server 1 und der andere Server 2.

Wurde Server 2 inzwischen befördert, bleibt der alte Server 1 deshalb abgelöst und übernimmt die Listen nicht. Danach holen Geräte und Server 2 alles zurück, was ihm fehlt.

**Nicht neu verbinden:** Wer stattdessen einen anderen, leeren Server als Server 2 verbindet, vergibt dieselbe Nummer für eine zweite Serverliste. Der alte Server 2 lässt sich danach nicht mehr zurückholen.

## Weiterleiten und einspringen

Solange Server 2 seinen Server 1 erreicht, reicht er alles an ihn durch: Website, Anmeldung, Abgleich und Kalender. Er fragt dafür jede Sekunde dessen `/health` ab.

Fehlt Server 1 **10 Sekunden** lang, springt Server 2 ein:

- Er nimmt Änderungen an, verteilt sie und bestätigt sie **vorläufig**. Sie bleiben deshalb auf den Geräten im Postausgang.
- Anmelden, Abmelden und Ausweise für den [temporären Server](TEMPORAERER-SERVER.md) gehen weiter, ebenso alles, was nur liest, auch hinter [Links nach außen](server.md#links-nach-außen).
- Sperren wirkt sofort. Hochladen von Dateien, neue Links, neue Konten, Rechte, Passwörter und Einstellungen lehnt er mit `503` ab und sagt, dass Server 1 dafür zurück sein muss (E9). Nachrichten mit Dateien im Chat und angefangene Dateien im Projekt warten so lange auf dem Gerät. Herunterladen geht weiter.

Was in dieser Zeit entsteht, liegt getrennt in `interim.db`, dem Zwischenstand. In der normalen Datenbank von Server 2 steht weiter nur, was Server 1 bestätigt hat.

Ist Server 1 zurück, geht es von selbst weiter:

1. Er verbindet sich mit Server 2 und bekommt alle Einträge aus dem Zwischenstand mit der Unterschrift ihres Geräts, danach neue Sitzungen, Abmeldungen und Sperren.
2. Er prüft jeden Eintrag wie einen, der direkt vom Gerät kommt. Es gelten seine Rechte und die normalen Konfliktregeln. Was er ablehnt, erfährt die Person auf ihrem Gerät.
3. Hat er alles und steht es auch in der Kopie auf Server 2, hält dieser kurz neue Anfragen an, überträgt den Rest und trennt die Geräte. Ab dann leitet er wieder weiter und löscht den Zwischenstand.

Nach einem Neustart antwortet Server 1 erst, wenn er alles aus dem Zwischenstand hat. Wer inzwischen gesperrt ist, kommt deshalb auch dort nicht mehr herein. Dauert das länger als 10 Sekunden, antwortet er trotzdem, und der Rest kommt danach. War nur die Verbindung zwischen den Servern weg, lief Server 1 weiter. Dann gilt die Sperre dort, sobald sie ankommt.

Das übersteht auch einen Neustart beider Server an jeder Stelle. Mehrmals Übertragenes ändert nichts.

| Lage | Verhalten |
| --- | --- |
| Server 1 ist aus | Server 2 springt ein. |
| Gerät erreicht nur Server 2, die Server sehen sich | Server 2 leitet weiter. |
| Beide laufen, sehen sich nicht, Geräte erreichen beide | Server 2 springt ein, aber niemand nutzt ihn. |
| Beide laufen, sehen sich nicht, manche Geräte erreichen nur Server 2 | Diese arbeiten dort vorläufig weiter. Danach gelten die normalen Konfliktregeln. |
| Beide sind weg | Nach 30 Sekunden springt im lokalen Netz der [temporäre Server](TEMPORAERER-SERVER.md) ein, falls ein PC dafür festgelegt ist. Sonst bleibt alles auf den Geräten, bis einer zurück ist. |

Bis die erste Kopie vollständig angekommen ist, springt Server 2 nicht ein.

## Wechsel auf den Geräten

Eine Adresse genügt. Beim ersten Abgleich bekommt das Gerät die Serverliste und kennt danach beide. „Mein Konto“ zeigt sie und die, mit der das Gerät gerade arbeitet.

- Fehlt Server 1 **10 Sekunden** lang, nimmt das Gerät Server 2. Antwortet Server 1 wieder **60 Sekunden** lang ohne Unterbrechung, geht es zurück. Kürzere Aussetzer ändern nichts.
- Solange es zwei Server gibt, fragt das Gerät alle 5 Sekunden nach, ob seiner noch antwortet. So fällt auch ein Rechner auf, der ohne Abschied verschwindet.
- Weist Server 2 ein Gerät ab, versucht es das Gerät weiter und kehrt zu Server 1 zurück. Nur dessen Ablehnung ist endgültig.

In der Seitenleiste steht, wie sicher die eigenen Einträge sind:

| Anzeige | Bedeutung |
| --- | --- |
| „Alles ist auf dem Server“ | Endgültig, von Server 1 bestätigt |
| „… auf Server 2 gesichert, aber noch nicht endgültig“ | Liegt auf Server 2 und weiter im Postausgang des Geräts |
| „… wartet auf den Server“ | Liegt nur auf diesem Gerät |

**Die Website** bleibt auf der Adresse, unter der sie geöffnet wurde, denn nur dort gibt der Browser ihre Daten heraus. Sie spricht dann mit dem anderen Server, und ihr Postausgang geht mit. Ist ihr eigener Server aus, startet sie aus dem Speicher des Browsers. Dafür muss sie dort schon einmal geöffnet gewesen sein.

Damit das ohne neue Anmeldung geht:

- **Beide Adressen gehören zur selben Domain**, zum Beispiel `s1.example.com` und `s2.example.com`. Sonst schickt der Browser das Cookie nicht mit, und die Website arbeitet bei einem Ausfall nur offline weiter.
- **Die Adressen in der Serverliste sind die, unter denen die Leute die Website öffnen.** Einer Website unter einer anderen Adresse antworten die Server nicht.
- **Beide Server waren einmal gleichzeitig erreichbar**, seit sich die Person angemeldet hat. Dabei nimmt die Website ihre Anmeldung mit: Sie holt bei einem Server einen Einmalcode und löst ihn beim anderen ein. Der Code gilt höchstens 60 Sekunden. Ein Cookie für die ganze Domain gibt es absichtlich nicht, denn das bekäme jeder andere Dienst darunter.

Fehlt etwas davon, steht das unter „Mein Konto“.

## Rollen ändern

Beides dürfen nur Admins, auf der Seite „Hauptserver“ oder direkt, und beides antwortet mit `204`. Befördern geht dort nur, während Server 2 einspringt und die Seite mit ihm arbeitet. Meist wechselt sie von selbst zu ihm, sonst öffne sie unter seiner Adresse.

**Geplanter Tausch**, zum Beispiel vor einem Umzug, auf Server 1: `POST /api/main-servers/swap`

Server 1 hält neue Anfragen an, bis Server 2 alles hat, und gibt dann in einem Schritt ab. Dauert das länger als 10 Sekunden oder fehlt noch eine Datei, bleibt alles beim Alten und die Antwort ist `409`.

**Beförderung**, wenn Server 1 dauerhaft verloren ist, auf Server 2: `POST /api/main-servers/promote`

Von selbst passiert das nie (E8). Ist Server 1 erreichbar oder noch verbunden, kommt `409`. Fällt er ohne Vorwarnung aus, gilt die alte Verbindung noch bis zu 50 Sekunden. Nach der Beförderung bestätigt der neue Server 1 alles Vorläufige endgültig.

Kommt der alte Server 1 später doch zurück, erfährt er beim ersten Kontakt von seiner neuen Rolle. Er bestätigt dann nichts mehr endgültig, bringt zurück, was dem neuen fehlt, und arbeitet als Server 2 weiter. Bis dahin lehnen ihn alle Geräte ab, die von der Beförderung wissen. Nach jedem Start fragt er deshalb bis zu 10 Sekunden lang zuerst Server 2, bevor er selbst antwortet.

## Trennen

`DELETE /api/main-servers/second` auf Server 1 nimmt Server 2 aus der Serverliste, auch wenn er gerade aus ist. Das dürfen nur Admins. `was_told` in der Antwort sagt, ob er es schon weiß. Sonst fragt er selbst nach, sobald er startet oder Server 1 wieder erreicht. Springt er bis dahin noch ein, ist wie immer alles nur vorläufig.

Danach beantwortet er alles mit `410` und nennt die Adresse von Server 1. Er springt nicht mehr ein und lässt sich nicht befördern. Was er vorläufig angenommen und noch nicht zurückgebracht hat, senden die Geräte noch einmal an Server 1. Anmeldungen, Abmeldungen und Sperren aus dieser Zeit gelten nicht weiter.

Seine Kopie bleibt auf ihm liegen, auch Konten und Passwort-Hashes. Wer sie nicht mehr braucht, löscht dort das Datenverzeichnis. Erst danach lässt er sich wieder als neuer Server 2 verbinden.

## Zustand

`GET /api/main-servers` zeigt Admins, wie es um die Kopie steht:

| Angabe | Bedeutung |
| --- | --- |
| `first` | Adresse von Server 1, leer ohne zweiten Server |
| `is_standing_in` | Springt Server 2 gerade ein? Dann antwortet er selbst und weiß nichts über den Stand seiner Kopie. |
| `second.address` | Adresse von Server 2 |
| `second.is_connected` | Sind beide gerade verbunden? |
| `second.is_complete` | Hat Server 2 gerade alles? |
| `second.missing_changes` | So viele Änderungen fehlen ihm. Leer, wenn er sich seit dem Start von Server 1 nicht gemeldet hat. |
| `second.missing_files` | So viele Dateien fehlen ihm, soweit bekannt |
| `second.returning_files` | So viele Dateien holt sich Server 1 gerade von ihm zurück |
| `requests` | Neue Server, die [angefragt haben](#verbinden), mit `id`, `address` und `first_address` |
| `second.problem` | Warum die Verbindung getrennt ist oder eine Datei nicht ankommt |

## Was Server 2 bekommt

| Daten | Wie |
| --- | --- |
| Änderungen und Entscheidungen | einzeln, mit den Unterschriften von Gerät und Server 1. Server 2 prüft die von Server 1. |
| Konten, Passwort-Hashes, App-Passwörter, Rechte und ihre Protokolle, auch die der Projekte, Anmeldungen, Schlüssel der Geräte, stumme Chats, Browser für Benachrichtigungen und der Schlüssel dafür | nach jeder Änderung ganz, Server 2 ersetzt seine in einem Schritt |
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
3. `proof`: Server 1 unterschreibt dasselbe. Server 2 lässt nur Server aus seiner Serverliste herein.
4. `ready`: Server 2 nennt seine Serverlisten, die letzte Bestätigung, die er hat, und den Datenstand, zu dem sie gehört.
5. Server 1 vergleicht die Listen und schickt fehlende. Kennt Server 2 neuere, übernimmt Server 1 sie und mit ihnen seine neue Rolle. Bleibt er Server 1, schickt er alles, was Server 2 noch nicht hat.
6. Fehlen Server 1 Dateien, auf die seine Einträge verweisen, fragt er Server 2 danach (`files_wanted`). Was es dort gibt, holt er Stück für Stück (`part_wanted`), auch frühere Fassungen.

7. Hat Server 2 alles, schickt er seinen Zwischenstand in Gruppen (`interim`). Server 1 antwortet mit dem Stand, ab dem die Kopie sie enthält (`interim_stored`). Ist alles zurückgegeben oder gibt es keinen Zwischenstand, meldet Server 2 das einmal (`interim_complete`).

Nach einem Start oder Wechsel verbindet sich auch Server 2 einmal mit Server 1, nur um die Serverlisten abzugleichen.

Beim ersten Verbinden kennt noch keiner den Schlüssel des anderen. Dann beweisen sich beide, dass sie den Einmalcode oder das Geheimnis aus der Anfrage kennen, ohne es dabei zu verschicken. In den Beweis gehen beide Schlüssel ein. Deshalb kann sich niemand dazwischensetzen.

Unverschlüsselt verbindet sich Server 1 nur mit dem eigenen Rechner.

## Wenn etwas dazwischenkommt

- **Verbindung weg oder Server 2 aus:** Server 1 arbeitet normal weiter und versucht es immer wieder, höchstens alle 30 Sekunden. Danach kommt nur, was fehlt. Angefangene Dateien gehen dort weiter, wo sie aufgehört haben.
- **Zwei Verbindungen gleichzeitig:** Nur die neueste darf auf Server 2 schreiben.
- **Server 1 hat ein Backup eingespielt:** Server 2 merkt das am neuen Datenstand, holt sich alles von vorn und schickt danach zurück, was Server 1 fehlt. Der prüft es wie bei den Geräten, siehe [ABGLEICH.md](ABGLEICH.md#nach-dem-einspielen-eines-backups). Danach holt sich Server 1 die Dateien, die ihm fehlen. Bricht das ab, geht es an derselben Stelle weiter. Was nicht zur Prüfsumme passt, nimmt er nicht an und meldet es bei `problem`. Konten und Rechte gelten so, wie sie im Backup stehen.
- **Die Serverliste im Backup ist veraltet:** Server 1 übernimmt die neueren Listen von Server 2. Wurde dieser inzwischen befördert, wird er selbst zu Server 2. Weiß er nach dem Backup nichts mehr von Server 2, muss ihm ein Admin [dessen Adresse nennen](#nach-einem-backup-aus-der-zeit-vor-dem-verbinden).
- **Server 2 hat ein Backup eingespielt:** Er bekommt, was ihm seitdem fehlt.
- **Verschiedene Serverlisten mit derselben Nummer:** Server 1 überträgt nichts mehr und meldet es bei `problem`. Entscheiden muss ein Admin.
- **Eine Datei ist auf Server 1 beschädigt:** Sie wird übersprungen und gemeldet, alle anderen kommen an.
- **Verschiedene Versionen:** Unterscheidet sich der Aufbau der Datenbanken oder das Protokoll, ruht die Kopie, bis beide Server aktualisiert sind.

## Grenzen

- Wer Server 2 betreibt, kann alles mitlesen, was er weiterleitet, auch Passwörter bei der Anmeldung. Er hält ohnehin alle Daten.
- Neue Konten aus Keycloak entstehen nur mit Server 1. Wer sich beim Einspringen über Keycloak anmeldet, muss es danach noch einmal tun. Eine entzogene Rolle fällt in dieser Zeit nur beim Anmelden auf.
- Beide Server müssen sich gegenseitig unter den Adressen aus der Serverliste erreichen. Kommt nur Server 2 zu Server 1 durch, aber nicht umgekehrt, behält er seinen Zwischenstand und springt weiter ein.
- Der Zwischenstand gehört nicht zum Backup von Server 2. Die Änderungen darin liegen auch noch auf den Geräten.
- Ein alter Server 1, der von einer Beförderung noch nichts weiß, nimmt weiter Änderungen an Konten und Rechten an. Der neue Server 1 überschreibt sie.
- Anmelden kann man sich auf der Website nur, wenn der Server ihrer Adresse läuft. Ist er aus, öffne die Adresse des anderen. Die Desktop-App versucht von selbst beide.
- Links aus „Kurz teilen“ führen zu dem Server, mit dem die Seite beim Teilen verbunden war. Fällt er aus, gehen sie erst wieder, wenn er zurück ist und die Seite ihn wieder nutzt.
- Startwerte aus `EP_OIDC_…` überträgt Server 1 nicht. Sie gelten nur, solange niemand Einstellungen für Keycloak gespeichert hat. Trag sie bis dahin auf beiden Servern ein.
- Nicht mehr verwendete Dateien räumt jeder Server für sich auf. Auf Server 2 kann das einige Tage später sein.
- Die [Grenzen für Dateien](server.md#einstellungen) müssen auf beiden Servern gleich sein. Ist Server 2 kleiner eingestellt, kommen große Dateien dort nicht an.
- HTTPS endet wie bei den Geräten am Proxy vor Server 2. Zwischen Proxy und Server müssen die Daten auf demselben Rechner bleiben.

## Testen

```sh
cargo test -p ep-server --test two_servers --test restored_server --test failover
cargo test -p ep-app --test server app_switches
docker compose build
scripts/test-two-servers.sh
```

Der erste Befehl trennt die Leitung zwischen zwei Servern an vielen Stellen, spielt Backups ein und prüft Einspringen, Tausch, Beförderung und den Wechsel der Geräte. Der zweite prüft ihn in der Desktop-App. Für die Website gibt es einen [Klicktest](../crates/ep-web/README.md#klicktest) mit zwei Servern. Das Skript startet zwei Container, lässt beide mitten in einer Datei abstürzen, spielt jede Lage aus der Tabelle oben durch und vergleicht danach alle Daten.
