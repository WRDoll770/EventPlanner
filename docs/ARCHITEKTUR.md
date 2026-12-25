# Architektur

> Das Konzept für Server, Abgleich, Offline-Betrieb und temporären Server ist seit dem 22.12.2026 vom Projektinhaber freigegeben. Neue offene Punkte werden hier markiert. Bitte nichts, das darauf beruht, ohne Rückfrage im Issue fest einbauen.

## Grundideen

- Jedes Gerät speichert zuerst lokal und sendet danach. Eine Änderung gilt erst als endgültig gesichert, wenn der Hauptserver sie bestätigt hat.
- Hauptserver, temporärer Server und Apps nutzen denselben Kern. Der temporäre Server ist die normale App mit eingeschalteter Serverfunktion und bestätigt nur vorläufig.
- Geräte erkennen sich am Schlüssel, nicht an der Adresse.
- Gespeichert wird eine Liste von Änderungen, der sichtbare Stand wird daraus berechnet. Unterlegene Stände bleiben im Verlauf.
- Jede Änderung nennt ein Objekt und das Projekt, zu dem es gehört. Das Projekt selbst trägt darin zweimal seine eigene Kennung. Material und seine einzelnen Geräte gehören zu keinem Projekt und stehen unter der Kennung 0. Seiten des Wikis stehen aus demselben Grund unter der Kennung 1, Nachrichten im Chat unter der Kennung 2, GDTF-Dateien der gemeinsamen Ablage unter der Kennung 3, Plugins für Lichtpulte unter der Kennung 4.

## Geplante Pakete

| Paket | Aufgabe |
| --- | --- |
| `ep-core` | Zusammenführen, Konflikte, Rechte und Zustände, ohne Netz, Uhr oder Dateizugriff |
| `planner-core` | Strom- und DMX-Planung, Import aus MVR und GDTF. [Vorhanden](../crates/planner-core/README.md). Die Oberfläche dazu steht in `ep-web` |
| `ep-planner` | Speichert Pläne aus `planner-core` als Änderungen im Verlauf von `ep-core`, ohne Netz, Uhr oder Dateizugriff |
| `ep-calendar` | Projekte als Kalendertermine im iCalendar-Format, ohne Netz, Uhr oder Dateizugriff |
| `ep-compare` | Dateiart erkennen, Texte und ZIP-Archive vergleichen, ohne Netz, Uhr oder Dateizugriff |
| `ep-gdtf` | GDTF-Dateien für die gemeinsame Ablage und die Planer prüfen und auslesen, ohne Netz, Uhr oder Dateizugriff |
| `ep-store` | Datenbank und Dateiablage |
| `ep-sync` | Protokoll, Verbindungen, Weiterleitung über andere Geräte. Siehe [ABGLEICH.md](ABGLEICH.md) |
| `ep-sync-model` | Modell des Abgleichs zum Prüfen, kein Teil der App. Siehe [ABGLEICH-MODELL.md](ABGLEICH-MODELL.md) |
| `ep-server` | HTTP-Schnittstelle, Website, Anmeldung, [Kalender](KALENDER.md), Backups, Updates |
| `ep-discovery` | Suche im lokalen Netz, Verbindung und Beitritt zum temporären Server |
| `ep-app` | Desktop-App mit Tauri 2. [Vorhanden](../crates/ep-app/README.md), mit und ohne Server |
| `ep-web` | Website mit Leptos. [Vorhanden](../crates/ep-web/README.md) für Projekte, Material, Packlisten, Strom, DMX, Wiki und Chat, mit Anmeldung und Abgleich |
| `ep-web-store` | Speichert für die Oberfläche, im Browser oder über die Desktop-App |
| `ep-share-relay` | Seiten und Downloads beim Tempshare, für Hauptserver und Desktop-App |
| `ep-web-policy` | Welche Skripte und Verbindungen der Browser der Website erlaubt, für Hauptserver und temporären Server |
| `ep-json` | Änderungen und Entscheidungen als JSON und der Stand daraus, für den Browserspeicher und zwischen Oberfläche und Desktop-App |

Website und Desktop-App nutzen dieselbe Oberfläche, gebaut mit Leptos. Entschieden am 21.12.2026, Gründe in [oberflaeche.md](entscheidungen/oberflaeche.md).

## Bausteine

| Zweck | Baustein |
| --- | --- |
| Server | `axum` auf `tokio`, Live-Meldungen über WebSocket |
| Datenbank | SQLite über `sqlx` |
| Desktop-App und Updates | Tauri 2 mit [Updater](APP-UPDATES.md) |
| Suche im Netz | `mdns-sd` |
| Verschlüsselung | `rustls` |
| Anmeldung | `openidconnect`, lokale Passwörter mit `argon2` |
| Dateiablage nach Prüfsumme | `blake3` |
| Backups | `tar`, verschlüsselt mit `age`, auf Wunsch auch oder nur in Google Drive. Zeitzonen mit `jiff` |
| Tests und Beweise | `proptest`, `kani`, `stateright` |

Versionen bitte beim Einbauen prüfen.

## Zwei Hauptserver

Der zweite Hauptserver ist optional. „Hauptserver“ meint in den übrigen Abschnitten Server 1. Was davon gebaut ist und wie man ihn verbindet, steht in [ZWEITER-SERVER.md](ZWEITER-SERVER.md).

- **Reihenfolge der Geräte:** Server 1, dann Server 2, dann der temporäre Server im lokalen Netz. Der temporäre Server startet erst, wenn 30 Sekunden lang keiner der beiden erreichbar ist.
- **Nur Server 1 bestätigt endgültig.** Server 2 hält eine vollständige Kopie. Erreicht er Server 1, leitet er alles weiter. Erreicht er ihn nicht, nimmt er Änderungen an und bestätigt sie vorläufig, wie der temporäre Server.
- **Warum:** Zwei Server allein können einen Ausfall nicht von einer gestörten Leitung unterscheiden. Bestätigten beide endgültig, gäbe es zwei Wahrheiten.
- **Geräte** leeren den Postausgang erst nach der Bestätigung von Server 1. Kommt sie über Server 2, muss das Gerät ihre Unterschrift prüfen können. Bestätigte Änderungen behalten sie mindestens 30 Tage und so lange, bis Server 1 meldet, dass auch Server 2 sie hat. Sonst könnten sie mit Server 1 verloren gehen.
- **Serverliste:** Adressen, Schlüssel und Rollen beider Server stehen in einer unterschriebenen Liste mit fortlaufender Nummer (`term`). Die höchste Nummer gilt. Eine Beförderung zählt dabei mehr als jede andere Änderung, sonst könnte ein abgeschnittener Server 1 sie mit eigenen Änderungen überstimmen. Erfährt ein früherer Server 1 von einer höheren Nummer, bestätigt er nichts mehr endgültig und liefert Fehlendes nach.
- **Neue Liste am Gerät:** Übernommen wird nur eine neuere Liste, die ein bekannter Server unterschrieben hat. Danach bietet das Gerät alle noch behaltenen Änderungen erneut an. Endgültige Bestätigungen mit einer älteren Liste zählen nicht mehr.
- **Wechselzeiten:** Nach 10 Sekunden ohne Server 1 nimmt ein Gerät Server 2, nach 60 Sekunden stabiler Verbindung geht es zurück. Beides sind einstellbare Startwerte. Die Regeln stehen in `ep-core`, Modul `main_servers`.
- **Rückkehr:** Ist Server 1 wieder da, gleicht Server 2 von selbst zu ihm ab. Danach übernimmt Server 1 den Verkehr wieder. Das ist der Normalfall, niemand muss etwas tun.
- **Rollen ändern:** Geplanter Tausch nur, wenn beide verbunden und abgeglichen sind. Nur wenn Server 1 dauerhaft verloren ist, macht ein Admin Server 2 auf dessen Website per Klick zu Server 1, nie von selbst (E8, entschieden am 21.12.2026).
- **Konten:** Es bleibt bei einem lokalen Admin, sein Konto gilt auf beiden Servern.

| Lage | Verhalten |
| --- | --- |
| Server 1 ist aus | Server 2 bestätigt vorläufig. |
| Gerät erreicht nur Server 2, die Server sehen sich | Server 2 leitet weiter, Server 1 bestätigt endgültig. |
| Beide laufen, sehen sich nicht, Geräte erreichen beide | Alle bleiben bei Server 1. |
| Beide laufen, sehen sich nicht, manche Geräte erreichen nur Server 2 | Diese arbeiten vorläufig weiter. Nach dem Abgleich gelten die normalen Konfliktregeln. |
| Beide sind weg | Der temporäre Server übernimmt. |

Entschieden am 21.12.2026:

- **E9:** Während Server 2 einspringt, können Admins sofort sperren und rauswerfen. Neue Rechte und Konten vergeben sie erst wieder mit Server 1.
- **E10:** Beide Server liegen unter derselben Domain, jeder mit eigener Subdomain, etwa `s1.example.com` und `s2.example.com`. So bleibt man im Browser nach einem Wechsel angemeldet.

## Temporärer Server

Wie sich Gerät und PC ohne Hauptserver gegenseitig prüfen, wie ein Admin den PC festlegt und was davon gebaut ist, steht in [TEMPORAERER-SERVER.md](TEMPORAERER-SERVER.md).

## Konflikte

Ein Konflikt entsteht nur, wenn zwei Personen dasselbe Feld geändert haben, ohne die Änderung der anderen zu kennen.

| Beteiligte | Ergebnis |
| --- | --- |
| Nutzer und Nutzer | Der neueste Stand gilt, der andere liegt im Verlauf. |
| Nutzer und Admin | Der Admin wird gefragt. Bis dahin gilt sein Wert vorläufig. |
| Admin und Admin | Alle Berechtigten werden gefragt. Die erste Entscheidung, die den Hauptserver erreicht, gilt (E4). |

„Admin“ steht hier für alle mit dem Recht „Konflikte entscheiden“. Umgesetzt ist das in `crates/ep-core/src/conflict.rs`. Dabei gilt außerdem:

- Löscht jemand ein Objekt, das jemand anderes gleichzeitig ändert, ist das ebenfalls ein Konflikt.
- Schreibt jemand ohne das Recht weiter, obwohl ein Konflikt offen ist, bleibt die Frage offen.
- Wer eine schon getroffene Entscheidung noch nicht kannte, ersetzt sie nicht. Es entsteht eine neue Frage.
- Gelöschtes kommt nur zurück, wenn es jemand bewusst wiederherstellt. Eine Löschung, die dabei nicht bekannt war, gilt weiter. Ist jemand mit dem Recht beteiligt, wird gefragt.

### Dateien

Jede Datei und jeder Ordner ist ein eigenes Objekt im Verlauf. Der Inhalt ist ein Feld mit Prüfsumme und Größe. Die Konfliktregeln oben gelten dadurch je Datei, und Arbeit an verschiedenen Dateien stört sich nie.

| Lage | Ergebnis |
| --- | --- |
| Verschiedene Dateien geändert, hinzugefügt oder gelöscht | Alles wird übernommen. |
| Zwei neue Dateien mit demselben Namen im selben Ordner | Beide bleiben. Die Oberfläche unterscheidet sie durch einen Zusatz. |
| Ordner gelöscht, gleichzeitig eine neue Datei darin angelegt | Die neue Datei bleibt und wandert an die Stelle, die `FileTree::from_merged` bestimmt. |
| Dieselbe Datei umbenannt und inhaltlich geändert | Beides wird übernommen, es sind verschiedene Felder. |
| Dieselbe Datei mit gleichem Inhalt | Kein Konflikt. |
| Dieselbe Datei mit verschiedenem Inhalt | Neueste Fassung oder Frage, siehe Tabelle oben. |

**Vergleichen:** Das Erkennen der Dateiart, der Textvergleich und das Lesen von Archiven stehen in einem eigenen Paket ohne Netz und Dateizugriff. Ausgeführt wird es auf dem Gerät der Person, die entscheidet, nie auf dem Server. MVR- und GDTF-Dateien sind ZIP-Archive und lassen sich deshalb ebenso öffnen.

**Seite zum Entscheiden:** Unter „Konflikte“ öffnet „Fassungen vergleichen“ alle Fassungen nebeneinander, mit Person, Zeitpunkt, Größe und Herunterladen. Texte zeigt sie mit markierten Unterschieden. Schließen ändert nichts. Der Inhalt kommt immer vom Server. Ohne Verbindung zeigt die Seite die Angaben und sagt, warum der Vergleich fehlt. Entscheiden geht auch dann. Dateien, die die App selbst anzeigt, vergleicht jeder, der sie lesen darf. Bei allen anderen braucht es dafür wie zum Herunterladen das Recht „Dateien herunterladen“. „Beide behalten“ legt eine neue Datei an und braucht deshalb „Dateien schreiben“. Fehlt eines davon, nennt die Seite es.

**Archive** vergleicht die Seite Eintrag für Eintrag. Gleiche Einträge sind ausgeblendet, jeder andere lässt sich öffnen, vergleichen und einzeln herunterladen. Gewählt wird immer das ganze Archiv. Entpackt wird in kleinen Stücken mit Pausen dazwischen, damit die Seite bedienbar bleibt. Schließt man sie, hört die Arbeit auf und alles Entpackte ist weg. Archive über 100 MB lassen sich nur herunterladen, ab zusammen 20 MB fragt die Seite vor dem Laden.

**Bilder und PDF** stehen nebeneinander. Größe, Ausschnitt und Seite stellt man für beide gemeinsam ein. SVG erscheint nur als Bild ohne eigene Adresse auf der Website, damit darin nie ein Skript läuft. Bilder mit mehr als 100 Millionen Bildpunkten und beschädigte Dateien zeigen nur die Angaben und das Herunterladen.

**Audio und Video** spielt der Browser selbst ab, mit gemeinsamem Start und Sprung an dieselbe Stelle. Zu hören ist immer nur eine Seite, umgeschaltet wird mit einem Klick. Er holt nur die Teile, die er gerade braucht, darum ist die Größe egal. In der Desktop-App gehen die Teile [durch die App](../crates/ep-app/README.md#ton-und-video). Formate, die der Browser nicht kennt, zeigen nur die Angaben zur Datei und das Herunterladen. Umgewandelt wird nichts.

**Fremder Inhalt:**

- Archive werden nur im Arbeitsspeicher gelesen. Pfade daraus dienen nur der Anzeige und werden nie zum Schreiben benutzt.
- Startwerte der Grenzen: 10.000 Einträge, 500 MB entpackt insgesamt, 100 MB je Eintrag, Archive in Archiven nur auf Klick und höchstens zwei Ebenen tief. Gezählt wird beim Entpacken, nicht nach den Angaben im Archiv.
- Text wird immer als Text gezeigt. HTML und SVG werden nie ausgeführt, XML lädt nichts nach und löst keine Entitäten auf.
- Wird eine Grenze überschritten oder ist die Datei beschädigt oder verschlüsselt, zeigt die App nur die Angaben zur Datei und das Herunterladen.

Beide Fassungen bleiben gespeichert, mindestens solange die Frage offen ist.

Entschieden am 22.12.2026:

- **E11:** Neben den Fassungen gibt es „Beide behalten“. Die zweite Fassung wird eine eigene Datei. Der alte Name gehört weiter zur Fassung, die vorläufig gilt. Die andere liegt im selben Ordner und trägt Person und Zeitpunkt im Namen. Freigaben für einzelne Personen gelten für sie nicht mit.
- **E12:** Löscht jemand eine Datei, die jemand anderes gleichzeitig ändert, und niemand mit dem Recht ist beteiligt, bleibt sie gelöscht. Sie liegt mit der späteren Änderung unter „Gelöschtes“ wie in einem Papierkorb und lässt sich wiederherstellen. Wer sie geändert hat, bekommt nach dem Abgleich eine Benachrichtigung. Der Hinweis steht oben in der App, bis die Person „Wiederherstellen“ oder „Verstanden“ wählt oder jemand anderes die Datei zurückholt. „Verstanden“ ist eine Änderung am gelöschten Objekt, die von der Löschung weiß. Dadurch gilt es ohne eigene Schnittstelle auf allen Geräten der Person, auch ohne Netz. Die Regel steht in `crates/ep-core/src/conflict/unseen_deletion.rs` und gilt für alle Objekte.
- **Wer entscheidet:** Nur Admins und Personen mit dem Recht „Konflikte entscheiden“. Schreibrecht an der Datei reicht nicht.
- **E13:** Personen mit diesem Recht entscheiden nur über Dateien, die sie sehen dürfen. Admins entscheiden über alle. Jede Datei wird einzeln entschieden, deshalb können mehrere Personen die Konflikte eines Abgleichs lösen. Ist an einem Konflikt niemand beteiligt, der über diese Datei entscheiden darf, gilt die neueste Fassung, bei einer Löschung E12.

## Tempshare

Ein Tempshare gibt Dateien vom Originalgerät per QR-Code weiter. Der Server ist nur Vermittler. Die Regeln für Ablauf, Passwortversuche und Stücke stehen in `crates/ep-core/src/temp_share.rs`.

**Übertragung:** Das Originalgerät hält eine WebSocket-Verbindung zum Server. Lädt jemand herunter, fordert der Server die Datei stückweise an und reicht jedes Stück sofort weiter. Das nächste holt er erst, wenn der Empfänger Platz hat. Startwerte: 1 MiB je Stück, höchstens 4 MiB je Download im Arbeitsspeicher.

**Nichts bleibt liegen:** Tempshares sind keine Objekte im Verlauf. Dateien, Dateinamen und Geheimnisse stehen weder in Datenbank, Abgleich und Backups noch im Protokoll. Nach einem Neustart des Servers meldet das Originalgerät seine laufenden Tempshares neu an. Antworten tragen `X-Accel-Buffering: no`, sonst speichert ein nginx davor große Dateien selbst zwischen.

| QR-Code | Ziel |
| --- | --- |
| Hier im Netz | Temporärer Server oder die eingetragene lokale Adresse des Hauptservers. Gibt es beides nicht, bietet die Desktop-App die Datei selbst an (E16). |
| Über das Internet | Der Hauptserver, mit dem das Originalgerät verbunden ist |

Geht ein Weg gerade nicht, steht dort der Grund statt des Codes. Beide Codes führen zu demselben Tempshare und gelten unabhängig voneinander. Der lokale Code enthält die aktuelle IP-Adresse und erneuert sich, wenn sie sich ändert. Beim Hauptserver ist es stattdessen die Adresse, die ein Admin einträgt, siehe [server.md](server.md#adresse-im-lokalen-netz).

**Desktop-App:** Sie liest jedes Stück direkt von der Festplatte und nur aus Dateien, die die Person im Fenster des Systems ausgewählt hat. Die Oberfläche kennt weder deren Ort noch den Schlüssel. Beim Schließen fragt die App, ob sie im Hintergrund weiter teilen soll, und beendet sich dort nach dem Ablauf von selbst. Nach dem Beenden der App gelten ihre Links nicht mehr.

**Über den temporären Server:** Er reicht Dateien genauso durch wie der Hauptserver, auch ganz ohne Internet. Hat nur ein anderes Gerät am Ort Internet, kann der Tempshare darüber auch online gehen, wenn die Person dort zustimmt. Den Ablauf beschreibt [TEMPORAERER-SERVER.md](TEMPORAERER-SERVER.md#dateien-kurz-teilen).

**Direkt aus der App:** Gibt es im lokalen Netz keinen Server, öffnet die Desktop-App selbst einen Zugang, meist auf Port 8481. Das gilt auch, wenn die Adresse des Servers nur auf diesem Rechner stimmt.

- Er ist nur offen, solange ein Tempshare läuft. Erreichbar sind allein dessen Seite und Dateien. Nach dem Ablauf werden laufende Downloads noch fertig.
- Ob geteilt werden darf und bis wann, entscheidet weiterhin der Hauptserver. Jeder Tempshare braucht deshalb zuerst seine Zustimmung. Fällt er danach aus, geht der direkte Code bis zum Ablauf weiter. Entzieht er das Recht in dieser Zeit, erfährt es die App erst, wenn er wieder da ist.
- Bei mehreren Netzwerkkarten steht die vorn, über die der Rechner ins Internet geht. VPN und virtuelle Netze stehen hinten. Die Person kann eine andere wählen.
- Ob eine Firewall blockiert, kann die App nicht sicher feststellen. Der Hinweis dazu steht da, bis ein anderes Gerät durchgekommen ist.
- Seite, Downloads und Bremse für Passwörter kommen aus `crates/ep-share-relay`, das auch der Hauptserver benutzt.

**Empfangen mit der Desktop-App:** Sie lädt über denselben Link wie ein Browser und braucht dafür kein Konto. Was sie empfängt, gehört zum Rechner.

- **Fortsetzen:** Nach einem Abbruch oder Neustart geht es dort weiter, wo es aufhörte. Kennt der Absender die Datei nur noch in einer anderen Fassung, lädt sie von vorn. Gilt der Link 10 Minuten lang nicht, hält die App an und wartet auf die Person. Wer denselben Link mit einer neuen Adresse einfügt, setzt damit fort.
- **Prüfen:** Das Originalgerät berechnet auf Anfrage die Prüfsumme (`blake3`) jedes Blocks von 256 MiB. Die App vergleicht am Ende alles, was auf der Festplatte steht. Ab dem ersten falschen Block lädt sie einmal neu, danach meldet sie den Fehler.
- **Name:** Bis dahin heißt die Datei `event-planner-<Kennung>.teil`. Erst danach bekommt sie ihren Namen, und nie überschreibt sie eine andere.
- **Vorübergehend behalten:** Ist die Zeit um, löscht die App ihre Kopie, auch wenn sie zwischendurch aus war. Vorher vergleicht sie den Inhalt mit dem Empfangenen. Ist er verändert, entscheidet die Person. Die Regel steht in `crates/ep-core/src/received_copy.rs`. Kopien an anderen Orten kennt die App nicht.

**Verschlüsselt zwischen zwei Apps:** Der direkte Zugang spricht auf demselben Anschluss für Browser unverschlüsselt und für Apps TLS 1.3. Beide Seiten leiten aus dem Link je einen Schlüssel ab und prüfen den der anderen. So beweist jede, dass sie den Link kennt, und er selbst geht nie unverschlüsselt durchs Netz.

- Antwortet unter `http://` etwas, das nicht verschlüsseln kann, etwa ein Hauptserver ohne HTTPS, fragt die App erst nach. Bis dahin hat sie den Link nicht verraten. Nur bei einer Adresse auf demselben Rechner fragt sie nicht.
- Grenze: Öffnet jemand denselben Link im Browser über `http://`, kann ein Mithörender ihn dabei lesen. Danach kann er selbst laden und sich auch gegenüber einer App ausgeben. Aufgezeichnete Übertragungen zwischen Apps bleiben trotzdem unlesbar.

**Zugang:** Der Link enthält ein zufälliges Geheimnis mit mindestens 128 Bit, dazu auf Wunsch ein Passwort. Er öffnet nur diese Dateien und gibt am temporären Server sonst keinen Zugriff. Die Seite dahinter zeigt Name, Größe, Absender und eine [Vorschau](server.md#vorschau). Bilder und Videos holt erst der Browser dazu, damit Link-Vorschauen in Messengern nichts laden.

**Ende:** Voreingestellt ist 1 Stunde. Danach beginnen keine neuen Downloads, laufende dürfen fertig werden. Bricht einer nach dem Ablauf ab, lässt er sich erst fortsetzen, wenn der Absender verlängert. „Beenden“ bricht alles sofort ab.

| Fall | Verhalten |
| --- | --- |
| Empfänger bricht ab | Fortsetzen mit `Range` und `ETag` |
| Originalgerät ist weg | 60 Sekunden warten, dann die Verbindung abbrechen. Der Download darf nie wie fertig aussehen. |
| Datei ändert sich | Abbrechen und auf beiden Seiten melden, nie alte und neue Teile mischen |

**Grenzen im Browser:** Am temporären Server und direkt aus der App gibt es kein HTTPS. Service Worker, Bildschirm wach halten, Speichern über die File System API und Web Crypto fehlen dort. Senden geht deshalb nur bei offener Seite, Empfangen als normaler Download. Die Übertragung ist dort nicht verschlüsselt, und die Oberfläche sagt das. Zwischen zwei Apps ist sie verschlüsselt.

**Löschen beim Empfänger:** Einen Download aus dem Browser kann niemand zurückholen. Nur die Desktop-App löscht ihre eigene Kopie auf Wunsch nach einer einstellbaren Zeit.

Entschieden am 22.12.2026:

- **E14:** Einen Tempshare erstellt nur, wer das eigene Recht „Kurz teilen“ hat. Admins vergeben es wie jedes andere und dürfen es selbst immer.
- **E15:** Wer den QR-Code hat, lädt ohne Konto und ohne Annahme am temporären Server, aber nur genau diese Dateien. Ein Passwort ist freiwillig.
- **E16:** Läuft im lokalen Netz kein Server, bietet die Desktop-App die Datei dort selbst an.
- **E17:** Verliert der Absender das Recht „Kurz teilen“, enden seine Tempshares sofort. Laufende Downloads brechen ab.
- **E18:** Nach dem Ablauf lässt sich ein abgebrochener Download nicht fortsetzen.
- **E19:** Der Absender kann einen Tempshare verlängern, auch nach dem Ablauf, solange sein Gerät die Datei noch anbietet. Link und Passwort bleiben gleich. Ein beendeter Tempshare bleibt beendet.

## Dateien ohne Verbindung hinzufügen

- Dateien für ein Projekt und neue Fassungen lassen sich immer hinzufügen, solange die Person ein Konto hat. In der Desktop-App geht es auch [ganz ohne Server](#dateien-ganz-ohne-server). Sie liegen auf dem Gerät und gehen von selbst hoch, sobald die Verbindung steht. Das übersteht Neuladen und Neustart, auf der Website und in der Desktop-App. Siehe E20.
- In den Verlauf kommt eine Datei erst, wenn ihr Inhalt beim Server ist. Vom Gerät verschwindet sie erst, wenn er auch den Eintrag bestätigt hat. Lehnt er ihn ab, etwa weil inzwischen das Recht fehlt, steht sie mit dem Grund wieder in der Liste, bis die Person sie noch einmal schickt oder verwirft.
- Fragen bleiben ebenso stehen: Der Name ist schon vergeben, jemand anderes war mit einer neuen Fassung schneller, oder die Datei ist gelöscht.
- Gibt es das Projekt auf dem Gerät nicht mehr, stehen wartende Dateien auf der Seite „Projekte“.
- Alle Tabs teilen sich die wartenden Dateien, und nur einer lädt hoch. Ohne HTTPS kennt der Browser dafür keine Sperre. Dann laden vielleicht zwei Tabs denselben Inhalt, eingetragen wird er trotzdem nur einmal.
- Reicht der Platz auf dem Gerät nicht, sagt die Seite das gleich und nimmt die Datei nicht an. Mit Verbindung geht sie ohne Kopie auf dem Gerät hoch, dafür muss die Seite offen bleiben. So ist es immer bei der GDTF-Ablage, außer die Desktop-App ist [am temporären Server](TEMPORAERER-SERVER.md#gdtf-ablage-und-plugins).
- Ansehen und Herunterladen gehen nur mit Verbindung. Ausgenommen ist, was die Desktop-App [offline behält](#dateien-offline-behalten).

## Dateien offline behalten

- In der Desktop-App lassen sich Dateien und Ordner eines Projekts offline behalten, siehe E20. Bei einem Ordner gilt das auch für alles, was später dazukommt. Auf der Website geht es nicht, weil der Browser seinen Speicher jederzeit leeren darf.
- Solange die Verbindung steht, holt die App neue Fassungen von selbst, eine Datei nach der anderen. Über das [Gerät einer anderen Person](TEMPORAERER-SERVER.md#kleine-dateien-über-die-brücke) lädt sie dafür nichts.
- Als vorhanden zählt eine Datei erst, wenn sie ganz da ist und ihre Prüfsumme stimmt. Nach einer Unterbrechung geht es an derselben Stelle weiter. Bis die neue Fassung da ist, bleibt die alte, und die Oberfläche nennt sie eine ältere Fassung.
- Reicht der Platz nicht, steht das bei der Datei. Die App löscht den Anfang wieder und versucht es später noch einmal.
- Mit Verbindung kommt alles vom Server, damit er jedes Mal die Rechte prüft. Nur ohne ihn öffnet die App die Kopie. Ändern lässt sie sich nicht.
- Behalten darf nur, wer „Dateien herunterladen“ hat. Fehlt das Recht oder der Zugriff später oder ist die Datei gelöscht, löscht die App die Kopie beim nächsten Abgleich. Darauf weist sie hin, bevor man das Behalten einschaltet.
- Beim Abmelden löscht die App alle Kopien, ebenso wenn der Server die Anmeldung nicht mehr annimmt, etwa bei einem gesperrten Konto. Die Auswahl merkt sie sich und lädt nach der nächsten Anmeldung neu.
- Die Kopien liegen unverschlüsselt im Datenordner der App. Unter macOS und Linux darf nur das eigene Benutzerkonto sie lesen, unter Windows schützt sie der Ordner des Benutzers.
- Was bleiben darf, entscheidet `keeps_copy` in `ep-core`.

## Dateien ganz ohne Server

- Wer die Desktop-App ohne Server nutzt, kann Dateien in Projekten hinzufügen, ansehen, herunterladen, ordnen, löschen und wiederherstellen, siehe E20. Freigaben gibt es dabei nicht, denn es gibt keine anderen Personen. Auf der Website geht es nicht, weil der Browser seinen Speicher jederzeit leeren darf.
- Die Inhalte liegen im Datenordner der App in derselben Art Ablage wie beim Hauptserver (`FileStore` in `ep-store`), benannt nach ihrer Prüfsumme. Ein Eintrag entsteht erst, wenn der Inhalt ganz da und geprüft ist. Fehlt der Platz, sagt die App das und legt nichts an.
- Die Inhalte sind nicht verschlüsselt. Unter macOS und Linux darf nur das eigene Benutzerkonto sie lesen, unter Windows schützt sie der Ordner des Benutzers.
- Übernimmt die Person ein Projekt in ein Konto, kommen Projekt und Ordner sofort dorthin. Dateien folgen einzeln im Hintergrund, mit allen Fassungen und auch gelöschte. Eine Datei steht im Konto erst, wenn ihre Inhalte beim Server sind. Bis dahin zeigt die App sie getrennt mit ihrem Stand.
- Welche Dateien noch fehlen, merkt sich die App vor dem Übernehmen in einer Liste. Nach einem Abbruch oder Neustart geht es dort weiter. Doppelt kommt nichts an, weil Einträge ihre Kennungen und Inhalte ihre Prüfsummen behalten.
- Hochgeladen wird nur mit eigener Verbindung zum Server 1, nicht über das Gerät einer anderen Person.
- Lehnt der Server eine Datei ab, bleibt sie mit dem Grund auf dem Rechner. Die Person versucht es noch einmal oder übernimmt sie doch nicht.
- Der Inhalt auf dem Rechner geht erst weg, wenn der Server den Eintrag bestätigt hat und das Projekt hier gelöscht ist. Bestätigt ist er auch, wenn die Person ihn inzwischen nicht mehr lesen darf. Stellt die Person das Projekt danach ohne Server wieder her, sagt die App bei diesen Dateien, dass sie im Konto liegen.
- Was gleich mitgeht und was auf dem Rechner bleiben muss, entscheiden `separate_files` und `contents_to_keep` in `ep-core`.

## Chat

- Eine Nachricht ist ein eigenes Objekt im Verlauf mit einem einzigen Feld. Darin stehen Ziel (Projekt oder Person), Angaben zu angehängten Dateien und Text zusammen, damit nie nur ein Teil ankommt. So nutzt der Chat denselben Abgleich wie alles andere, auch ohne Netz.
- Eine Nachricht lässt sich nicht ändern, nur löschen: die eigene immer, im Chat eines Projekts auch durch Admins. Wiederherstellen geht nicht. Deshalb gibt es im Chat keine Konflikte. Der Text einer gelöschten Nachricht bleibt im Verlauf gespeichert.
- Lesen und Schreiben sind getrennte Rechte, für den Chat der Projekte und für Direktnachrichten je eigene, siehe [Rechte](#rechte). Löschen zählt als Schreiben.
- Ohne Hauptserver geht der Chat der Projekte über den temporären Server, aber nur in den dafür festgelegten Projekten. Direktnachrichten verschließt die App für jedes Gerät einzeln, der temporäre Server kann sie und ihre Dateien nicht lesen, siehe [TEMPORAERER-SERVER.md](TEMPORAERER-SERVER.md#direktnachrichten-über-den-pc).
- Direktnachrichten schickt der Server nur an die beiden, siehe [ABGLEICH.md](ABGLEICH.md#direktnachrichten). Wer den Server betreibt, kommt trotzdem an die gespeicherten Daten. Dort sind sie nicht Ende zu Ende verschlüsselt.
- Gelöschte und gesperrte Personen stehen nicht zur Auswahl. Eine Nachricht, die ohne Netz an ein inzwischen gelöschtes Konto entstand, lehnt der Server ab. Sie bleibt mit dem Grund beim Verfasser stehen. Wer gesperrt ist, liest nach dem Entsperren, was in der Zwischenzeit ankam.
- Was gelesen und was stumm ist, merkt sich jeder Browser je Konto und gleicht es über den Server mit den anderen Geräten dieses Kontos ab. Gelesenes bleibt gelesen, bei „stumm“ gilt die letzte Umstellung. Das steht nicht im Verlauf, weil den auch andere bekommen. Andere Personen erfahren es nie, auch Admins nicht. Wer den Server betreibt, käme an die gespeicherten Daten.
- Ein neues Gerät fragt erst den Server, was schon gelesen ist. Nur auf dem ersten Gerät einer Person zählt alles Bisherige als gelesen.
- Die Website benachrichtigt, solange sie irgendwo offen ist, und nur über HTTPS oder auf dem eigenen Rechner. Bei geschlossener Website geht es nur über den Push-Dienst des Browsers. Das schaltet jede Person je Browser selbst ein, auf iPhone und iPad mit demselben Knopf wie die Benachrichtigungen selbst. Ein Admin kann es für den Server abschalten. Der Dienst bekommt eine Anfrage ohne Inhalt, siehe [server.md](server.md#benachrichtigungen-bei-geschlossener-website).
- Die Desktop-App benachrichtigt über das Betriebssystem, solange sie geöffnet ist. Dafür braucht sie kein Internet.
- Bilder, Sprachnachrichten und andere Dateien liegen in der Dateiablage des Servers, im Verlauf stehen nur Name, Größe und Prüfsumme. Ansehen und anhören darf sie, wer die Nachricht lesen darf. Speichern darf sie nur, wer auch „Dateien herunterladen“ hat. Wird sie gelöscht, räumt der Server die Dateien weg.
- Eine Nachricht mit Dateien kommt erst in den Verlauf, wenn die Dateien beim Server sind. Am temporären Server nimmt sie die Desktop-App, siehe [TEMPORAERER-SERVER.md](TEMPORAERER-SERVER.md#dateien-und-sprachnachrichten-im-chat). Bis dahin liegt sie auf dem Gerät und zeigt, wie weit sie ist. Das übersteht auch ein Neuladen. Nach einem Abbruch geht es an derselben Stelle weiter.
- Dateien anderer lassen sich nur mit Verbindung zum Server ansehen und herunterladen, das Gerät behält sie nicht.
- Von selbst zeigt die Oberfläche nur Bilder in Formaten, die nichts ausführen können, und höchstens 15 MB große. Videos und Tonaufnahmen spielt sie in Teilen ab, egal wie groß sie sind. PDF und Texte öffnet der Knopf „Ansehen“ im selben Fenster wie bei Dateien im Projekt. Alles andere, auch SVG und HTML, lässt sich nur herunterladen.
- Sprachnachrichten sind höchstens 10 Minuten lang. Das Mikrofon erlauben Browser nur über HTTPS oder auf dem eigenen Rechner.
- Formatierung steht als Markdown im Text der Nachricht. Angezeigt wird sie wie im Wiki, HTML bleibt dabei Text. Listen und Benachrichtigungen zeigen nur die Wörter.
- Die Regeln stehen in `chat.rs` in `ep-core`.

## Rechte

- Jeder Bereich hat ein Recht zum Lesen und eins zum Schreiben: Projekte (mit Packliste, Strom, DMX und Checkliste), Dateien, Material, Wiki, Projekt-Chat, Direktnachrichten, GDTF-Ablage und Plugins. Keins schließt das andere ein. Neue Konten haben keins davon.
- **Nur schreiben** heißt: Der Server schickt aus dem Bereich nichts, auch nicht das Eigene. Sobald er einen eigenen Eintrag bestätigt, löscht ihn das Gerät. Was noch wartet oder abgelehnt wurde, bleibt auf dem Gerät sichtbar.
- **Dateien** sieht, wer „Dateien lesen“ hat und für wen sie freigegeben sind. „Alle Dateien lesen“ erspart die Freigabe, gilt aber nur zusammen mit „Dateien lesen“. Wer Dateien nur schreiben darf, kann neue anlegen, aber keine vorhandene ändern, denn dafür müsste er sie sehen. Zum Anlegen gehört, was an der eigenen neuen Datei noch fehlt, also Name und Ordner.
- **Dateien herunterladen** ist ein eigenes Recht und gilt auch für Dateien im Chat. Ohne es gibt der Server nur heraus, was die Oberfläche selbst anzeigt: Bilder, Videos, Tonaufnahmen, PDF und Texte. Dabei muss auch der Anfang des Inhalts zur Endung passen, sonst genügte Umbenennen. Auch in ein anderes Projekt, in eine Nachricht oder als 3D-Modell lässt sich der Inhalt ohne das Recht nicht übernehmen. Ganz verhindern lässt sich das Speichern nicht. Was ein Gerät anzeigt, hat es auch bekommen, und einen Bildschirm kann jeder abfotografieren.
- **GDTF-Dateien löschen** ist ein eigenes Recht und gilt auch für selbst hochgeladene. Hochladen und Wiederherstellen erlaubt „GDTF-Ablage schreiben“. Zum Herunterladen braucht es „GDTF-Ablage lesen“ und „Dateien herunterladen“. Die Ablage gehört zu keinem Projekt, Rechte in einem Projekt zählen dort nicht.
- **Plugins löschen** ist genauso ein eigenes Recht, für ganze Plugins und einzelne Versionen. Anlegen, ändern, Versionen hochladen und Gelöschtes zurückholen erlaubt „Plugins schreiben“, auch bei Plugins von anderen. Zum Herunterladen braucht es „Plugins lesen“ und „Dateien herunterladen“, für die Bilder genügt „Plugins lesen“. Auch Plugins gehören zu keinem Projekt.
- **Konflikte** entscheidet nur, wer den Bereich auch lesen darf.
- Admins dürfen alles. Nur fremde Direktnachrichten sehen auch sie nicht.
- **Rechte je Projekt:** Was jemand allgemein darf, gilt auch in jedem Projekt. Dort lässt sich mehr erlauben oder etwas ausdrücklich verbieten. Vergeben lassen sich Lesen und Schreiben von Projekt, Dateien und Projekt-Chat, dazu „Alle Dateien lesen“, „Dateien herunterladen“ und „Konflikte entscheiden“. Material, Wiki, Direktnachrichten, GDTF-Ablage, Plugins und „Kurz teilen“ gelten für den ganzen Server und bleiben Sache der Admins.
  - Ein **Eintrag** für eine Person besteht aus einer Rolle, einzeln erlaubten und ausdrücklich verbotenen Rechten, jeweils soweit eingestellt. Ein Verbot geht immer vor, auch vor der Rolle. Ändert ein Admin die allgemeinen Rechte, wirkt das sofort in allen Projekten, außer wo ein Verbot steht. Rollen verbieten nichts.
  - **Owner** dürfen in ihrem Projekt alles aus dieser Liste und verwalten Rollen und Einträge. Dazu gehört „Konflikte entscheiden“: Ändern ein Owner und jemand anderes gleichzeitig dasselbe, entsteht also ein Konflikt wie bei Admins. Owner wird, wer ein Projekt anlegt, sofern die Person „Projekte lesen“ hat. Sonst sähe sie es trotz fehlendem Leserecht. Weitere Owner ernennen und entfernen nur Admins. Ein Projekt kann mehrere haben oder keinen. Projekte aus der Zeit vor den Ownern haben keinen, bis ein Admin jemanden bestimmt.
  - **Rollen** gehören zu einem Projekt. Eine Änderung gilt sofort für alle, die sie haben. Löschen lässt sich eine Rolle erst, wenn niemand sie mehr hat.
  - Das alles steht nicht im Verlauf, sondern in eigenen Tabellen, und ändert sich nur mit Verbindung zu Server 1. Server 2 bekommt eine Kopie. Jede Anfrage ändert nur eine Angabe, damit niemand die Änderung von jemand anderem überschreibt.
  - Was noch wartet, prüft der Server mit den Rechten, die beim Abgleich in diesem Projekt gelten.
- **Material aus verborgenen Projekten** zählt mit, damit niemand etwas für frei hält, das schon verplant ist (#484). Wer „Material lesen“ hat, bekommt deshalb auch aus Projekten ohne Leserecht, wie viel wovon in welchem Zeitraum eingeplant ist, und sonst nichts. Name, Location, Personen und Kennung des Projekts bleiben auf dem Server. Die Oberfläche schreibt „ein anderes Projekt, das du nicht sehen darfst“.
  - Man erfährt dadurch, dass es an diesen Tagen ein weiteres Projekt gibt, was es braucht und wann sich das ändert. Gleiche Zeiträume bei mehreren Material-Einträgen lassen vermuten, dass sie zum selben Projekt gehören. Zusammengefasst sind sie nicht.
  - Ohne „Material lesen“ schickt der Server nichts davon, und das Gerät löscht, was es hatte.
  - Ohne Verbindung gilt der letzte bekannte Stand. Über den temporären Server kommt nichts Neues dazu.
  - „Passt so“ bei einer Überbuchung gilt nur für Leute, die dieselben Projekte sehen. Wer eins davon nicht lesen darf, bekommt den Punkt noch einmal zur Bestätigung.
- Die Regeln stehen in `permission.rs` in `ep-core`. Dass kein Recht zu lesen eins zu schreiben ersetzt und umgekehrt, ist dort mit Kani bewiesen. Für die Rechte je Projekt steht dort auch der Beweis, dass nur ein ausdrückliches Verbot ein allgemeines Recht wegnimmt, dass sie nie über das Projekt hinaus gelten, niemanden zum Admin machen und dass Owner nichts anderes vergeben können.

## GDTF-Ablage

Auf der Seite „GDTF“ stehen alle Geräte mit ihren DMX-Modi und Fassungen. Suchen geht auch ohne Verbindung, Hoch- und Herunterladen nur mit. In der Desktop-App gehen neue Dateien auch [über den temporären Server](TEMPORAERER-SERVER.md#gdtf-ablage-und-plugins).

- Jede Datei ist ein eigenes Objekt im Verlauf und ändert sich nie. Ihre Kennung ist der Anfang der Prüfsumme. Dieselbe Datei ergibt deshalb immer denselben Eintrag, auch wenn zwei Personen sie gleichzeitig hochladen.
- Im Verlauf stehen Prüfsumme, Größe, Hersteller, Name, Kennung des Geräts, neueste Revision und DMX-Modi mit Kanalzahl. Alles davon kommt aus der Datei selbst, darum gibt es keine Konflikte. Der ursprüngliche Dateiname wird nicht gespeichert. Beim Herunterladen heißt die Datei `Hersteller@Gerät@Revision.gdtf`.
- Eine neue Fassung ist eine weitere Datei. Sie gehört zum selben Gerät, wenn die `FixtureTypeID` gleich ist. Fehlt diese, zählen Hersteller und Name.
- Vor dem Hochladen prüft die Oberfläche die Datei. Sie nennt dann den Grund, ohne etwas zu senden. Verbindlich prüft sie der Server noch einmal. Dafür entpackt er sie einmal ganz, nur im Arbeitsspeicher und nie auf die Festplatte, und vergleicht die Angaben im Eintrag mit denen in der Datei. Das macht er für eine Datei nach der anderen.
- Auch der Inhalt gelöschter Dateien bleibt gespeichert, damit sie sich wiederherstellen lassen. Der zweite Hauptserver bekommt alle Dateien, der temporäre Server nur, was während eines Ausfalls dazukommt.
- Abgelehnt werden beschädigte und verschlüsselte Archive, Verknüpfungen, doppelte Pfade und Pfade, die aus dem Archiv hinausführen. Startwerte der Grenzen: 100 MB je Datei, 16 MB für die `description.xml`, sonst wie bei [Archiven im Vergleich](#dateien).
- Die Regeln stehen in `gdtf.rs` in `ep-core`, die Prüfung in `ep-gdtf`, die Seite in `gdtf_page.rs` in `ep-web`.

## Plugin-Share

Auf der Seite „Plugins“ stehen alle Plugins für Lichtpulte mit Bild, Titel und Pult. Jedes hat eine eigene Seite mit allen Versionen, die neueste oben. Der Event Planner verteilt nur Dateien und führt kein Plugin aus. Vor dem Herunterladen steht dort, dass niemand das Plugin geprüft hat.

Suchen, Angaben ändern, Löschen und Wiederherstellen gehen auch ohne Verbindung. Hochladen, Herunterladen und Bilder brauchen den Server, das steht dann auf der Seite. In der Desktop-App gehen neue Versionen und Bilder auch [über den temporären Server](TEMPORAERER-SERVER.md#gdtf-ablage-und-plugins).

- Jedes Plugin ist ein Objekt im Verlauf. Titel, Beschreibung, Pult, Autor und Bilder lassen sich ändern.
- Jede Version ist ein eigenes Feld, benannt nach ihrer Nummer. Darin stehen Pult-Software, Beschreibung der Änderungen und je Datei Name, Prüfsumme und Größe. Es zählt nur, was zuerst da war. So bleiben die Dateien einer Version immer gleich.
- Eine Nummer ist für immer vergeben, auch nach dem Löschen ihrer Version. Groß- und Kleinschreibung und ein „v“ davor zählen nicht. Oben steht die zuletzt hochgeladene Version, nicht die höchste Nummer.
- Dateinamen, die als Pfad gelesen werden könnten oder die ein Betriebssystem nicht speichern kann, werden abgelehnt. So kommt jede Datei unter ihrem Namen wieder heraus.
- Bilder sind PNG, JPEG oder WebP, erkannt am Inhalt. SVG ist nicht erlaubt, weil es Skripte enthalten kann.
- Der Server prüft jede Angabe mit denselben Regeln noch einmal und bei Bildern, ob das Format zum Inhalt passt. Eine Version nimmt er erst an, wenn das Plugin Titel und Pult hat. Gibt es die Nummer schon, lehnt er ab, egal welche Uhrzeit das Gerät nennt. Zurückholen lässt sich eine gelöschte Version nur unverändert.
- Den Inhalt der Plugin-Dateien prüft niemand. Der Server gibt sie immer so heraus, dass der Browser sie speichert und nicht öffnet, einzeln oder alle zusammen als ZIP-Archiv.
- Auch der Inhalt gelöschter Versionen und ersetzter Bilder bleibt gespeichert. Der zweite Hauptserver bekommt alles, der temporäre Server nur, was während eines Ausfalls dazukommt.
- Startwerte der Grenzen: 50 Dateien und 100 MB je Version, 10 Bilder je Plugin mit je 5 MB.
- Was an einer neuen Version nicht erlaubt ist, nennt die Oberfläche, bevor sie etwas sendet. Bricht die Verbindung beim Hochladen ab, geht es von selbst weiter, solange das Fenster offen ist. Eingetragen wird die Version erst, wenn alle Dateien beim Server sind.
- Gelöschte Plugins stehen unter „Gelöschtes“, einzeln gelöschte Versionen auf der Seite ihres Plugins.
- Die Regeln stehen in `plugin.rs` in `ep-core`, die Seiten in den Dateien `plugin_*.rs` in `ep-web`.

## Checkliste

Die offenen Punkte eines Projekts werden immer neu aus den Daten berechnet, siehe `crates/ep-core/src/checklist.rs`. Gespeichert werden nur eigene Aufgaben und Bestätigungen mit „Passt so“. Eine Bestätigung gilt für genau eine Ursache. Ändert sich diese, ist der Punkt wieder offen. Konflikte, eigene Aufgaben und eine fehlende Projektdauer lassen sich nicht bestätigen.

Aufgaben und Bestätigungen sind Objekte des Projekts im Verlauf, siehe `crates/ep-core/src/checklist/stored.rs`. Die Kennung einer Bestätigung ist zugleich die Kennung ihres Objekts. Zurückgenommen wird sie mit einem Feld und nicht durch Löschen, weil gelöschte Objekte gelöscht bleiben.

Strom- und DMX-Planer melden ihre Punkte als `PlannerPoint`, siehe `crates/ep-planner/src/checklist.rs`. Hinweise und Warnungen lassen sich bestätigen, Fehler wie eine Überlastung oder eine fehlende Leistung nur beheben. Eine Bestätigung hängt an der Regel, den betroffenen Dingen und den Werten in `Issue::cause`, nicht am Text oder an Namen.

Nicht jedes Projekt nutzt beide Planer. Fehlende Leistung und fehlende Stromkreise stehen deshalb erst in der Checkliste, wenn es eine Zuleitung gibt, fehlende Adressen und Linien erst, wenn es einen Node gibt (entschieden in #224). Die Seiten der Planer zeigen immer alles.

## Getroffene Entscheidungen

- **E1 (21.12.2026, genauer gefasst am 24.12.2026):** Am temporären Server können die Apps alles, nur Entscheidungen zu Konflikten bleiben beim Hauptserver. Gebaut sind bisher die Projektdaten, Dateien im Projekt, der Projekt-Chat mit seinen Dateien, Material, Wiki, GDTF-Ablage, Plugins und Direktnachrichten mit ihren Dateien, verschlüsselt, damit der PC sie nicht lesen kann. Es fehlen noch Freigaben von Dateien. Der Browser arbeitet dort nur bei bestehender Verbindung und speichert nichts offline.
- **E2 (21.12.2026):** Der festgelegte PC übernimmt nach 30 Sekunden ohne Hauptserver von selbst.
- **E3 (21.12.2026):** Ein Gerät bleibt ohne Hauptserver 14 Tage angemeldet.
- **E4 (21.12.2026):** Widersprechen sich zwei Admins, werden alle Berechtigten gefragt. Die erste Entscheidung, die den Hauptserver erreicht, gilt.
- **E5 (21.12.2026):** Gäste ohne Konto dürfen am temporären Server nur lesen und nur in freigegebenen Projekten.
- **E6 (21.12.2026):** Der Hauptserver braucht eine eigene Domain, damit HTTPS funktioniert.
- **E7 (21.12.2026):** Material wird als Stückzahl geführt. Einzelne Geräte bekommen nur wo nötig zusätzlich eine Seriennummer.
- **E20 (24.12.2026):** Dateien im Projekt sollen auch ohne Verbindung nutzbar sein: hinzufügen (#478), in der Desktop-App offline behalten (#479) und in der Desktop-App ganz ohne Server (#480). Behalten darf nur, wer „Dateien herunterladen“ hat. Nach dem Entzug des Zugriffs bleibt eine Kopie lesbar, bis das Gerät wieder Verbindung hat. Gebaut sind alle drei Schritte: [Hinzufügen](#dateien-ohne-verbindung-hinzufügen), [Behalten](#dateien-offline-behalten) und [ganz ohne Server](#dateien-ganz-ohne-server).
- **E21 (24.12.2026):** Wer „Material lesen“ hat, sieht, dass Material für ein Projekt ohne Leserecht eingeplant ist, aber nur Material, Menge und Zeitraum (#484). Dadurch erfährt man, dass es an diesen Tagen ein weiteres Projekt gibt. Gebaut, siehe [Rechte](#rechte).

## Reihenfolge

1. `ep-core` mit Datenmodell, Konfliktregeln, Rechten und Beweisen
2. Hauptserver und eine App mit Speichern, Abgleich und lokaler Anmeldung. Parallel ein Versuch zur Netzsuche und Schlüsselprüfung auf Mac, Windows und Linux.
3. Keycloak, Auswahl bei Konflikten, Dateien und Backups
4. Temporärer Server mit Annehmen, Rauswerfen und Rückgabe
5. Weiterleitung über andere Geräte, danach Updates vom Server
6. Zweiter Hauptserver, möglich ab Schritt 3. Das Modell dafür wird vor dem Bau des Abgleichs geprüft.
