# Abgleich zwischen Gerät und Hauptserver

> **Stand:** Gebaut für einen Hauptserver, die Desktop-Apps (#19) und die Website (#21). Den zweiten Hauptserver beschreibt [ZWEITER-SERVER.md](ZWEITER-SERVER.md), der Wechsel dorthin kommt mit #81 und #83, der temporäre Server mit #30.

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
2. `SyncClient::start` mit den Adressen der Hauptserver und dem Cookie der Anmeldung aufrufen. Verbinden, Senden, Empfangen und Wiederverbinden laufen dann von selbst.
3. Eigene Änderungen mit `Store::save` speichern, Entscheidungen mit `Store::save_decision`, danach `SyncClient::wake` aufrufen.
4. `SyncClient::status` zeigt, ob das Gerät verbunden ist und warum nicht. Steigt dort `revision`, gibt es Neues: `Store::snapshot` und `Store::refused` neu laden.
5. Abgelehntes aus `Store::refused` mit dem Grund anzeigen. Erst `Store::discard_refused` löscht es, auf Wunsch der Person.

## Unterschiede bei der Website

- Der Abgleich beginnt nach dem Anmelden von selbst. Jeder offene Tab hat eine eigene Verbindung, alle teilen sich Datenbank und Schlüssel. Beim Speichern prüft jeder Tab in derselben Transaktion, was schon da ist. Deshalb kommt nichts doppelt an, und es entsteht keine Lücke.
- Beim WebSocket verrät der Browser nicht, warum ein Server ablehnt, und zeigt die Lebenszeichen nicht. Die Seite fragt deshalb vor dem Verbinden und danach alle 30 Sekunden `GET /api/session`.
- Der geheime Schlüssel liegt in der Datenbank des Browsers. Lesen kann ihn nur diese Website, aber auch jedes Skript, das in ihr läuft.
- Von einem Hauptserver, der nur einspringt, zeigt die Website fremde Änderungen erst, wenn sie endgültig bestätigt sind. Eigene bleiben im Postausgang.
- Bei derselben Gelegenheit holt sie mit `GET /api/people` die Namen aller Personen und merkt sie sich für die Zeit ohne Verbindung.

## Ablauf

Ein Eintrag ist eine Änderung oder eine Entscheidung zu einem Konflikt. Alles läuft als JSON über einen WebSocket.

1. Das Gerät meldet sich mit dem Cookie der Anmeldung und schickt `hello`: Versionen, öffentlicher Schlüssel, Zufallswert.
2. Der Server antwortet mit `welcome`: gewählte Version, Schlüssel, Zufallswert, Uhrzeit, Konto, Nummer der Serverliste und ob er endgültig bestätigt. Er unterschreibt das zusammen mit den Angaben des Geräts.
3. Das Gerät prüft Unterschrift und Schlüssel. Dann schickt es `proof`: seine Unterschrift über dasselbe, die letzte Bestätigung, die es kennt, und die Kennung des Datenstands, zu dem sie gehört.
4. Der Server schickt `ready` mit der Kennung seines Datenstands und der Nummer seiner letzten Bestätigung. Danach sendet jede Seite unabhängig:
   - das Gerät `push` mit seinem Postausgang, in Gruppen und in der Reihenfolge, in der die Einträge entstanden sind
   - der Server `confirmed` mit allem, was nach der letzten bekannten Bestätigung kam, auch von anderen Geräten, und jedes Neue sofort
   - der Server `refused` für Abgelehntes und `fault`, wenn er die Verbindung mit einem Grund beendet

Der Server nummeriert alles Bestätigte ohne Lücke. Die Bestätigung eines eigenen Eintrags ist seine Stelle in dieser Reihe. Fehlt eine Nummer, trennt das Gerät und fragt neu.

Er speichert zuerst dauerhaft und bestätigt danach. Bricht die Verbindung dazwischen ab, schickt das Gerät den Eintrag noch einmal. Der Server erkennt ihn wieder, speichert nichts doppelt und bestätigt erneut, auch wenn das Recht inzwischen fehlt.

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
- **Rechte:** Der Server liest sie für jede Gruppe neu. Wer abgemeldet wird, bekommt spätestens nach 20 Sekunden nichts mehr, bei einer Sperre des Kontos sofort. Änderungen am Material brauchen „Material bearbeiten“, Änderungen an Wiki-Seiten „Wiki bearbeiten“, alle anderen „Projekte bearbeiten“, Entscheidungen „Konflikte entscheiden“. Einen Eintrag, der jemanden zum Admin macht, gibt es nicht.
- **Recht zu entscheiden:** Ob die Person bei ihrer Änderung Konflikte entscheiden durfte, steht in der Bestätigung. So kommen alle Geräte zum selben Ergebnis.
- **Endgültige Zeit:** Liegt die Zeit eines Eintrags in der Zukunft, gilt stattdessen die Zeit der Ankunft. Er kommt dabei immer nach allem, worauf er sich bezieht. Sonst gewänne ein Gerät mit falscher Uhr jeden Vergleich. Die ursprüngliche Zeit bleibt gespeichert, weil die Unterschrift des Geräts sonst nicht mehr passte.

## Ablehnungen

Endgültig abgelehnt wird ein Eintrag, wenn das Recht fehlt, jemand anderes den Konflikt zuerst entschieden hat, der Konflikt so nicht mehr besteht, unter derselben Kennung etwas anderes gespeichert ist oder der Eintrag größer als 1 MiB ist.

Er verlässt dann den Postausgang und zählt nicht mehr zum sichtbaren Stand, bleibt aber mit dem Grund auf dem Gerät. Die Ablehnung ist unterschrieben und nennt die Prüfsumme des Eintrags. Das Gerät nimmt sie nur an, wenn es genau diesen Eintrag gerade gesendet hat.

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

`term` ist die Nummer der Serverliste aus `ep_core::Term`. Mit einem Server, der eine ältere Liste hat als das Gerät, gleicht es nicht ab. Ein einzelner Hauptserver bleibt bei der ersten Nummer. Mit dem Verbinden von Server 2 steigt sie. Geräte gleichen bisher nur mit Server 1 ab, und der antwortet immer endgültig.

Ältere Nummern in einzelnen Bestätigungen sind in Ordnung, solange sie direkt vom heutigen Server 1 kommen, denn dann hat er den Eintrag. Leitet jemand anderes Bestätigungen weiter (#30, #31, #81), muss das Gerät sie zusätzlich mit `ServerList::check_confirmation` prüfen.

Bestätigte Änderungen löscht kein Gerät. Regel 1 des Modells für zwei Hauptserver ist damit eingehalten.

## Versionen

Beide Seiten nennen alle Versionen, die sie sprechen, und nehmen die neueste gemeinsame. Jede neue Version muss auch die vorherige weiter unterstützen, damit Apps und Server nicht gleichzeitig aktualisiert werden müssen. Bisher gibt es nur Version 1.

Unbekannte zusätzliche Angaben in einer Nachricht werden übergangen. Eine neue Art von Nachricht geht deshalb auch ohne neue Version, solange nur die sie bekommen, die sie mit so einer Angabe ankündigen: `return` geht nur an Server, die in `ready` einen Datenstand nennen. Jede andere Änderung an den Nachrichten oder den unterschriebenen Bytes braucht eine neue Version. Ein Test hält die Form von Version 1 fest.

## Verbindung

| Was | Wert |
| --- | --- |
| Pause bis zum nächsten Versuch | 1 Sekunde, danach immer länger bis 30 Sekunden, jeweils etwas zufällig |
| Lebenszeichen des Servers | alle 20 Sekunden |
| Verbindung gilt als tot | nach 50 Sekunden Stille |
| Größter Eintrag | 1 MiB |

Nach einer Abmeldung oder wenn ein anderer Server antwortet, versucht es das Gerät nicht von selbst weiter, weil erst jemand etwas tun muss.

## Grenzen

- Alle angemeldeten Konten bekommen alle Projekte und alle Seiten des Wikis. Rechte zum Ansehen einzelner Projekte gibt es in den Anforderungen nicht.
- Ändert ein Admin die Rechte, erfährt ein verbundenes Gerät das erst aus einer Ablehnung oder über `GET /api/session`.
- Ist ein Backup älter als die Serverliste, etwa von vor dem Verbinden mit Server 2, gleichen die Geräte erst wieder mit dem Server ab, wenn er die neuere Liste zurückhat. Wie das geht, steht in [ZWEITER-SERVER.md](ZWEITER-SERVER.md#nach-einem-backup-aus-der-zeit-vor-dem-verbinden).
- Was ein Browser bestätigt bekam, bevor die Website frühere Bestätigungen aufhob, kann er nach dem Einspielen eines Backups nur zurückbringen, wenn es sein eigener Eintrag ist.
- Baut eine angenommene Änderung auf einer abgelehnten auf, bleibt diese bei allen anderen als fehlend vermerkt (`ObjectState::missing`).
- Wird die Datenbank eines Geräts kopiert, haben zwei Geräte denselben Schlüssel. Das ist nicht vorgesehen.
