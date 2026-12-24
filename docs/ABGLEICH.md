# Abgleich zwischen Gerät und Hauptserver

> **Stand:** Gebaut für Desktop-Apps (#19) und Website (#21), mit einem oder zwei Hauptservern. Den zweiten und den Wechsel zwischen beiden beschreibt [ZWEITER-SERVER.md](ZWEITER-SERVER.md). Über den temporären Server läuft ein eigener, einfacherer Ablauf, siehe [TEMPORAERER-SERVER.md](TEMPORAERER-SERVER.md#abgleich-über-den-pc).

Der Ablauf folgt den Regeln aus [ABGLEICH-MODELL.md](ABGLEICH-MODELL.md).

| Teil | Wo |
| --- | --- |
| Was der Server annimmt und dabei festlegt | `ep-core`, `judge` in `entry.rs` |
| Nachrichten, Schlüssel und Unterschriften | `ep-sync` |
| Verbindung des Geräts, nur mit `features = ["client"]` | `ep-sync`, `client.rs` |
| Verbindung des Servers, `GET /api/sync` | `ep-server`, `sync.rs` |
| Dauerhaft Gespeichertes | `ep-store`, `sync.rs` |
| Dasselbe für die Website | Verbindung in `ep-web`, `sync.rs`, Gespeichertes in `ep-web-store`, `sync.rs` |

## So nutzt ihn eine App

1. `device_key(&store)` liefert den Schlüssel des Geräts. Dessen Kennung gehört als Gerät in jeden Zeitstempel.
2. `SyncClient::start` mit einer bekannten Adresse und dem Cookie der Anmeldung aufrufen. Verbinden, Senden, Empfangen, Wiederverbinden und der [Wechsel zu Server 2](ZWEITER-SERVER.md#wechsel-auf-den-geräten) laufen dann von selbst.
3. Eigene Änderungen mit `Store::save` speichern, Entscheidungen mit `Store::save_decision`, danach `SyncClient::wake` aufrufen.
4. `SyncClient::status` zeigt, ob das Gerät verbunden ist, mit welchem Server und warum nicht. In `on_second` steht, was Server 2 schon vorläufig hat. `is_detour` heißt, dass es [über ein anderes Gerät](TEMPORAERER-SERVER.md#über-ein-anderes-gerät-zum-hauptserver) geht. Steigt dort `revision`, gibt es Neues: `Store::snapshot` und `Store::refused` neu laden.
5. Abgelehntes aus `Store::refused` mit dem Grund anzeigen. Erst `Store::discard_refused` löscht es, auf Wunsch der Person.

## Unterschiede bei der Website

- Der Abgleich beginnt nach dem Anmelden von selbst. Jeder offene Tab hat eine eigene Verbindung, alle teilen sich Datenbank und Schlüssel. Beim Speichern prüft jeder Tab in derselben Transaktion, was schon da ist. Deshalb kommt nichts doppelt an, und es entsteht keine Lücke.
- Beim WebSocket verrät der Browser nicht, warum ein Server ablehnt, und zeigt die Lebenszeichen nicht. Die Seite fragt deshalb vor dem Verbinden und danach alle 30 Sekunden `GET /api/session`.
- Der geheime Schlüssel liegt in der Datenbank des Browsers. Lesen kann ihn nur diese Website, aber auch jedes Skript, das in ihr läuft.
- Die Website spricht auch mit dem Hauptserver, von dem sie nicht stammt. Die Server erlauben das nur Adressen aus der Serverliste. Wie sie ihre Anmeldung mitnimmt, steht in [ZWEITER-SERVER.md](ZWEITER-SERVER.md#wechsel-auf-den-geräten).
- Bei derselben Gelegenheit holt sie mit `GET /api/people` die Namen aller Personen und wer gesperrt oder gelöscht ist und merkt sich das für die Zeit ohne Verbindung.

## Ablauf

Ein Eintrag ist eine Änderung oder eine Entscheidung zu einem Konflikt. Alles läuft als JSON über einen WebSocket.

1. Das Gerät meldet sich mit dem Cookie der Anmeldung und schickt `hello`: Versionen, öffentlicher Schlüssel, Zufallswert.
2. Der Server antwortet mit `welcome`: gewählte Version, Schlüssel, Zufallswert, Uhrzeit, Konto, Nummer der Serverliste und ob er endgültig bestätigt. Er unterschreibt das zusammen mit den Angaben des Geräts.
3. Das Gerät prüft Unterschrift und Schlüssel. Dann schickt es `proof`: seine Unterschrift über dasselbe, die letzte Bestätigung, die es kennt, die Kennung des Datenstands, zu dem sie gehört, und die Nummern aller Plätze, zu denen es nur einen Platzhalter hat.
4. Der Server schickt `ready` mit der Kennung seines Datenstands und der Nummer seiner letzten Bestätigung. Danach sendet jede Seite unabhängig:
   - das Gerät `push` mit seinem Postausgang, in Gruppen und in der Reihenfolge, in der die Einträge entstanden sind
   - der Server `confirmed` mit allem, was nach der letzten bekannten Bestätigung kam, auch von anderen Geräten, und jedes Neue sofort
   - der Server `withheld` statt `confirmed` für alles, was die Person nicht sehen darf, siehe [Dateien](#dateien-nur-für-leute-mit-zugriff)
   - der Server `hidden_bookings` mit dem Material aus Projekten, die die Person nicht lesen darf, siehe [unten](#material-aus-verborgenen-projekten)
   - der Server `refused` für Abgelehntes und `fault`, wenn er die Verbindung mit einem Grund beendet

Der Server nummeriert alles Bestätigte ohne Lücke. Die Bestätigung eines eigenen Eintrags ist seine Stelle in dieser Reihe. Fehlt eine Nummer, trennt das Gerät und fragt neu.

Er speichert zuerst dauerhaft und bestätigt danach. Bricht die Verbindung dazwischen ab, schickt das Gerät den Eintrag noch einmal. Der Server erkennt ihn wieder, speichert nichts doppelt und bestätigt erneut, auch wenn das Recht inzwischen fehlt.

## Dateien nur für Leute mit Zugriff

Name, Ordner, Größe und Prüfsumme einer Datei bekommt nur ein Gerät, dessen Person die Datei sehen darf. Dafür braucht sie „Dateien lesen“, und die Datei oder ein Ordner darüber muss für sie freigegeben sein. Mit „Alle Dateien lesen“ geht es auch ohne Freigabe, und Admins sehen alles. Für Ordner gilt dasselbe. Eine Datei ist dabei immer ganz sichtbar oder gar nicht, mit allen früheren Fassungen. Welche Änderung zu einer Datei gehört, sagt `is_file_change` in `ep-core`, wer sie sieht `ProjectFiles::is_shared_with`.

1. An der Stelle jeder verborgenen Bestätigung schickt der Server einen Platzhalter: Nummer, Unterschrift der Bestätigung und Prüfsumme des Eintrags, alles vom Server unterschrieben. Die Nummern bleiben so ohne Lücke. Projekt und Datei nennt er nicht.
2. Das Gerät merkt sich den Platz. Hat es den Eintrag schon, löscht es ihn.
3. Bekommt die Person Zugriff, schickt der Server alle fehlenden Bestätigungen mit ihren alten Nummern als `confirmed`. Verliert sie ihn, schickt er für die alten Nummern `withheld`. Das geschieht sofort, wenn sich eine Freigabe, der Ordner oder ein Recht ändert, und sonst beim nächsten Verbinden, denn in `proof` steht, wozu das Gerät nur Platzhalter hat.

Wer eine Datei oder einen Ordner anlegt, bekommt beim Bestätigen eine eigene Freigabe dafür. Das gilt auch, wenn der Eintrag nach einem Backup zurückkommt. Eine gelöschte Datei sehen weiter alle, die sie zuletzt sahen, sonst erführen ihre Geräte nichts von der Löschung.

Ändern, löschen, wiederherstellen und entscheiden darf nur, wer die Datei sieht. Geprüft wird beim Annehmen. Aus etwas anderem, zum Beispiel einer Aufgabe, kann nachträglich keine Datei werden, sonst ließe es sich vor allen anderen verstecken.

Server 2 bekommt immer alles, dazu die Freigaben mit der Kopie der Konten.

Ein älteres Gerät nennt in `proof` keine Platzhalter. Muss der Server ihm etwas vorenthalten, beendet er die Verbindung mit der Bitte, die App zu aktualisieren. Ohne solche Dateien gleicht es ab wie bisher.

## Bereiche nur für Leute mit Leserecht

Genauso ist es mit Projekten, Material, Wiki, Projekt-Chat, Direktnachrichten, GDTF-Ablage und Plugins. Für ein Projekt, seine Dateien und seinen Chat gelten die Rechte in diesem Projekt. Fehlt der Person das Recht, einen Bereich zu lesen, bekommt ihr Gerät für alles darin nur Platzhalter, auch für die eigenen Einträge. Das Gerät löscht den eigenen Eintrag, sobald der Server ihn bestätigt hat. Schaltet ein Admin oder ein Owner des Projekts das Recht ein, kommt alles nach. Wird es ausgeschaltet, verschwindet alles von den Geräten.

## Material aus verborgenen Projekten

Wer „Material lesen“ hat, muss auch mitzählen können, was Projekte ohne Leserecht brauchen. Dafür schickt der Server `hidden_bookings`: eine Liste aus Material, Menge und Zeitraum, je Projekt und Material ein Eintrag, sortiert nach dem Inhalt. Aus welchem Projekt etwas kommt, steht nicht darin. Hat das Projekt keine Dauer, fehlt der Zeitraum.

- Die Liste ist immer vollständig und ersetzt die vorige. Passt sie nicht in eine Nachricht, steht in allen außer der letzten `has_more`. Das Gerät speichert erst mit der letzten.
- Sie kommt nach jedem Verbinden und immer dann, wenn sich etwas daran ändert, auch durch ein Recht. Fehlt „Material lesen“, ist sie leer.
- Verschwindet ein Projekt für die Person, kommt die Liste vor den Platzhaltern. Kommt es dazu, kommt sie nach den Bestätigungen. Für einen Moment zählt Material dann höchstens doppelt, aber nie gar nicht.
- Sie ist nicht einzeln unterschrieben, denn sie gilt nur für diese Verbindung und dieses Gerät und wird nie weitergegeben.

## Direktnachrichten

Eine Direktnachricht bekommen nur die Person, die sie schrieb, und die, an die sie geht. Für Admins gilt keine Ausnahme. Alle anderen Geräte bekommen wie bei Dateien einen Platzhalter, ebenso für die Löschung. Wer die beiden sind, steht in der Nachricht selbst und ändert sich nie. Server 2 bekommt auch sie.

## Nach dem Einspielen eines Backups

Dem Server fehlt dann, was er nach dem Backup bestätigt hatte. Die Geräte haben es noch.

1. `ep-server restore` gibt dem Datenstand eine neue zufällige Kennung und beendet alle Sitzungen.
2. Beim nächsten Verbinden passt die Kennung des Geräts nicht mehr, und der Server antwortet mit `"resumed": false`. Dasselbe geschieht, wenn er die letzte Bestätigung des Geräts nicht kennt.
3. Das Gerät hebt alle Bestätigungen als frühere auf und holt sich alles vom Server ab Nummer 1. Zu sehen ist weiter alles.
4. Hat es alles bis zur Nummer aus `ready`, fehlt dem Server genau das, wozu keine neue Bestätigung kam. Das schickt es mit `return`, in der früheren Reihenfolge und vor seinem Postausgang. Dazu gehören auch Einträge anderer Personen und Geräte.
5. Der Server prüft seine eigene Unterschrift auf jeder früheren Bestätigung. Sie belegt, dass er Unterschrift und Rechte damals geprüft hat. Heutige Rechte spielen deshalb keine Rolle. Zeit und Recht zu entscheiden bleiben, die Nummer ist neu. Kennt er den Eintrag schon, etwa von einem anderen Gerät, speichert er nichts doppelt.
6. Er lehnt nur ab, wenn unter derselben Kennung etwas anderes gespeichert ist oder jemand den Konflikt seitdem neu entschieden hat. Das bleibt auf dem Gerät mit dem Grund stehen.

An der letzten Bestätigung allein ließe sich ein Backup nicht immer erkennen: Danach kann dieselbe Nummer wieder demselben Eintrag gehören, obwohl davor einer fehlt.

Vorläufige Bestätigungen und solche von einem anderen Server zählen nicht. Hat die Person einem neuen Server zugestimmt, kommen eigene Einträge zurück in den Postausgang und werden wie neue geprüft. So ist es auch bei einem älteren Server, der keinen Datenstand nennt.

## Was nur der Server festlegt

- **Verfasser:** Der Eintrag muss von der angemeldeten Person stammen. Änderungen einer anderen Person bleiben im Postausgang, bis sie sich wieder anmeldet.
- **Rechte:** Der Server liest sie für jede Gruppe neu. Wer abgemeldet wird, bekommt spätestens nach 20 Sekunden nichts mehr, bei einer Sperre des Kontos sofort. Jede Änderung braucht das Recht, in ihrem Bereich zu schreiben: „Projekte schreiben“, „Dateien schreiben“, „Material schreiben“, „Wiki schreiben“, „Projekt-Chat schreiben“, „Direktnachrichten schreiben“, „GDTF-Ablage schreiben“ oder „Plugins schreiben“. Löschen in der GDTF-Ablage braucht stattdessen „GDTF-Dateien löschen“, bei Plugins und ihren Versionen „Plugins löschen“. In einem Projekt zählen die Rechte dort. Lesen muss die Person nicht dürfen. Entscheidungen brauchen „Konflikte entscheiden“ und das Recht, den Bereich zu lesen. Bei einer Datei, die es schon gibt, kommt der Zugriff auf sie dazu. Einen Eintrag, der jemanden zum Admin macht, gibt es nicht.
- **Recht zu entscheiden:** Ob die Person bei ihrer Änderung Konflikte entscheiden durfte, steht in der Bestätigung. So kommen alle Geräte zum selben Ergebnis.
- **Endgültige Zeit:** Liegt die Zeit eines Eintrags in der Zukunft, gilt stattdessen die Zeit der Ankunft. Er kommt dabei immer nach allem, worauf er sich bezieht. Sonst gewänne ein Gerät mit falscher Uhr jeden Vergleich. Die ursprüngliche Zeit bleibt gespeichert, weil die Unterschrift des Geräts sonst nicht mehr passte.

## Ablehnungen

Endgültig abgelehnt wird ein Eintrag, wenn das Recht oder der Zugriff auf die Datei fehlt, der Inhalt einer Datei nicht hochgeladen ist, jemand anderes den Konflikt zuerst entschieden hat, der Konflikt so nicht mehr besteht, unter derselben Kennung etwas anderes gespeichert ist, eine Nachricht im Chat ungültig ist, jemand anderem gehört oder an ein gelöschtes Konto geht oder der Eintrag größer als 1 MiB ist.

Den Inhalt einer Datei muss die App deshalb [hochladen](server.md#dateien-hoch--und-herunterladen), bevor sie die Datei oder ihre neue Fassung einträgt. Er darf auch aus einer anderen Datei im selben Projekt stammen, die die Person sehen darf. Liegt die Datei in einem anderen Projekt, muss sie sie dort auch herunterladen dürfen. Sonst käme jeder, der eine Prüfsumme kennt, mit einer eigenen neuen Datei an fremden Inhalt.

Ein abgelehnter Eintrag verlässt den Postausgang und zählt nicht mehr zum sichtbaren Stand, bleibt aber mit dem Grund auf dem Gerät. Die Ablehnung ist unterschrieben und nennt die Prüfsumme des Eintrags. Das Gerät nimmt sie nur an, wenn es genau diesen Eintrag gerade gesendet oder nach ihm gefragt hat.

**Änderungen anderer:** Über den [temporären Server](TEMPORAERER-SERVER.md#abgleich-über-den-pc) oder von Server 2 hat ein Gerät manchmal fremde Änderungen, über die Server 1 noch nicht entschieden hat. Damit abgelehnte nicht für immer stehen bleiben:

1. Der Server merkt sich von jeder abgelehnten Änderung Prüfsumme und Grund, bevor er sie dem Verfasser meldet.
2. Kennt das Gerät alle Bestätigungen des Servers, schickt es `ask_refused` mit den Prüfsummen der fremden Änderungen, die dann noch unbestätigt sind. Kommen später welche dazu, fragt es danach ebenso, die Website erst beim nächsten Verbinden.
3. Der Server antwortet mit `refused` für alles, was er abgelehnt hat, sofort oder sobald es so weit ist. Zu allem anderen sagt er nichts, denn vielleicht war das Gerät des Verfassers nur noch nicht verbunden.
4. Das Gerät löscht die abgelehnten fremden Änderungen, aber nie etwas Bestätigtes. Beim Verfasser bleiben sie mit dem Grund stehen.

Jeder andere Fehler, zum Beispiel eine volle Festplatte am Server, beendet nur die Verbindung. Der Postausgang bleibt, wie er ist.

## Schlüssel und Vertrauen

- Jedes Gerät und jeder Server erzeugt beim ersten Mal einen Ed25519-Schlüssel. Er liegt in der eigenen Datenbank, die nur der eigene Nutzer lesen darf. **Ein Backup des Servers enthält damit auch seinen geheimen Schlüssel.**
- Die Kennung eines Geräts ist wie in `ep-discovery` der Anfang der SHA-256-Prüfsumme seines öffentlichen Schlüssels. Niemand kann deshalb unter fremder Kennung senden.
- Beim ersten Verbinden vertraut das Gerät dem Schlüssel, den der Server nennt. Für die Adresse bürgt dabei das TLS-Zertifikat. Danach akzeptiert es nur noch diesen Schlüssel. Antwortet ein anderer Server, hält der Abgleich an, bis jemand mit `Store::forget_main_server` ausdrücklich zustimmt.
- Unverschlüsselt verbindet sich das Gerät nur mit dem eigenen Rechner.
- Beide unterschreiben beide Zufallswerte, beide Schlüssel und alle angebotenen Versionen. Eine mitgeschnittene Anmeldung lässt sich dadurch nicht wiederholen, und niemand kann unbemerkt eine ältere Version erzwingen.
- Jede Unterschrift nennt ihren Zweck. Eine vorläufige Bestätigung lässt sich nicht als endgültige ausgeben.
- Unterschrieben wird nicht das JSON, sondern eine eindeutige Folge von Bytes aus `ep-sync`, `encoding.rs`.

Der Server prüft die Unterschrift des Geräts und merkt sich dessen Schlüssel. Andere Geräte prüfen nur die Unterschrift des Servers. Sie bekommen die des Geräts mit, aber noch nicht seinen Schlüssel.

## Vorläufige Bestätigungen und mehrere Server

`standing` sagt, ob ein Server endgültig (`final`) oder nur vorläufig (`provisional`) antwortet. Nach einer vorläufigen Antwort bleibt der Eintrag im Postausgang. Das Gerät sendet ihn auf dieser Verbindung nicht noch einmal, auf der nächsten schon.

`term` ist die Nummer der Serverliste aus `ep_core::Term`. Mit einem Server, der eine ältere Liste hat als das Gerät, gleicht es nicht ab. Ein einzelner Hauptserver bleibt bei der ersten Nummer. Mit dem Verbinden von Server 2 und jedem Wechsel der Rollen steigt sie.

Mit `ready` schickt der Server alle unterschriebenen Serverlisten. Das Gerät übernimmt neuere, wenn ein bekannter Hauptserver sie unterschrieben hat, und prüft, ob der Server nach der neuesten so antworten darf: Server 1 endgültig, Server 2 nur vorläufig. Geräte, die Serverlisten nicht verstehen, sagen das in `proof`. Sie bekommen von Server 2 und nach einem Wechsel die Aufforderung, sich zu aktualisieren.

Ältere Nummern in einzelnen Bestätigungen sind in Ordnung, solange sie direkt vom heutigen Server 1 kommen, denn dann hat er den Eintrag. Unterschrieben haben muss sie, wer damals Server 1 war. Springt Server 2 ein, gibt er auch Bestätigungen von Server 1 aus seiner Kopie weiter. Leitet jemand anderes welche weiter (#30), muss das Gerät sie zusätzlich mit `ServerList::check_confirmation` prüfen.

Wer einspringt, nennt keinen Datenstand. Kennt er die letzte Bestätigung des Geräts nicht, beginnt das Gerät deshalb nicht von vorn, denn ihm fehlt vielleicht nur das Neueste von Server 1.

Bestätigte Änderungen löscht ein Gerät nur, wenn die Person eine Datei nicht mehr sehen darf. Für alles andere ist Regel 1 des Modells für zwei Hauptserver damit eingehalten. Geht eine verborgene Änderung auf dem Server verloren, kann dieses Gerät sie nicht zurückbringen, wohl aber jedes andere mit Zugriff.

## Versionen

Beide Seiten nennen alle Versionen, die sie sprechen, und nehmen die neueste gemeinsame. Jede neue Version muss auch die vorherige weiter unterstützen, damit Apps und Server nicht gleichzeitig aktualisiert werden müssen. Bisher gibt es nur Version 1.

Unbekannte zusätzliche Angaben in einer Nachricht werden übergangen. Eine neue Art von Nachricht geht deshalb auch ohne neue Version, solange nur die sie bekommen, die sie mit so einer Angabe ankündigen: `return` geht nur an Server, die in `ready` einen Datenstand nennen, `ask_refused` nur an solche, die dort `remembers_refusals` nennen, `withheld` und die Ablehnungen wegen fehlenden Zugriffs oder Inhalts nur an Geräte, die in `proof` ihre Platzhalter nennen, und `hidden_bookings` nur an Geräte, die dort `understands_hidden_bookings` nennen. Ältere Apps zählen Material aus verborgenen Projekten deshalb weiter nicht mit. Jede andere Änderung an den Nachrichten oder den unterschriebenen Bytes braucht eine neue Version. Ein Test hält die Form von Version 1 fest.

## Verbindung

| Was | Wert |
| --- | --- |
| Pause bis zum nächsten Versuch | 1 Sekunde, danach immer länger bis 30 Sekunden, jeweils etwas zufällig |
| Lebenszeichen des Servers | alle 20 Sekunden |
| Verbindung gilt als tot | nach 50 Sekunden Stille |
| Größter Eintrag | 1 MiB |

Nach einer Abmeldung oder wenn ein anderer Server antwortet, versucht es das Gerät nicht von selbst weiter, weil erst jemand etwas tun muss.

## Grenzen

- Leserechte gelten für einen ganzen Bereich, in Projekten für jedes Projekt einzeln. Einzeln verborgen sind außerdem Dateien, Ordner und Direktnachrichten.
- Ändert ein Admin ein Recht zu schreiben, erfährt ein verbundenes Gerät das erst aus einer Ablehnung oder über `GET /api/session`. Danach fragen App und Website alle 30 Sekunden.
- Wer nur schreiben darf, arbeitet blind: Die App kann nicht zeigen, was sich dabei überschneidet. Mit dem Bestätigen verschwindet das Eigene vom Gerät. Was noch wartet oder abgelehnt wurde, bleibt dort zu sehen, damit nichts still verloren geht.
- Aus den Platzhaltern lässt sich ablesen, wie viele verborgene Einträge es zusammen gibt und wann sie ankamen.
- Was die Person schon gesehen hat, kann sie sich gemerkt oder kopiert haben. Gelöscht wird es erst, wenn sich das Gerät wieder verbindet.
- Freigaben, die nach einem Backup entstanden, fehlen nach dem Einspielen. Jemand muss sie neu erteilen. Eigene Dateien sieht jeder weiter.
- Alle Nummern der Platzhalter stehen in `proof`. Bei mehr als etwa 400.000 wäre diese Nachricht zu groß.
- Ist ein Backup älter als die Serverliste, etwa von vor dem Verbinden mit Server 2, gleichen die Geräte erst wieder mit dem Server ab, wenn er die neuere Liste zurückhat. Wie das geht, steht in [ZWEITER-SERVER.md](ZWEITER-SERVER.md#nach-einem-backup-aus-der-zeit-vor-dem-verbinden).
- Was ein Browser bestätigt bekam, bevor die Website frühere Bestätigungen aufhob, kann er nach dem Einspielen eines Backups nur zurückbringen, wenn es sein eigener Eintrag ist.
- Baut eine angenommene Änderung auf einer abgelehnten auf, bleibt diese bei allen anderen als fehlend vermerkt (`ObjectState::missing`).
- Der Server merkt sich die letzten 10.000 abgelehnten Änderungen. Fragt ein Gerät erst nach älteren, bleiben sie dort als unbestätigt stehen. Dasselbe gilt für alles, was er vor diesem Programmstand abgelehnt hat, und für Ablehnungen, die nach dem Einspielen eines Backups fehlen.
- Wird die Datenbank eines Geräts kopiert, haben zwei Geräte denselben Schlüssel. Das ist nicht vorgesehen.
