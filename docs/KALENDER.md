# Projekte im Kalender (CalDAV)

Der Server zeigt Projekte in jeder Kalender-App, die CalDAV kann. Jedes Projekt ist ein ganztägiger Termin mit Name, Location und Notiz. Ändern lassen sich Projekte nur im Event Planner.

## Einrichten

Du brauchst einen Server, der über HTTPS erreichbar ist, siehe [server.md](server.md#von-anderen-geräten-erreichen).

1. Leg für jedes Gerät ein eigenes App-Passwort an. Tippe auf der Website oben auf deinen Namen. Der Teil „Projekte im Kalender“ führt dich durch. Das Passwort zeigt der Server nur dieses eine Mal.
2. Füge in der Kalender-App ein CalDAV-Konto hinzu und trag die drei angezeigten Angaben ein: Serveradresse, Benutzername und Passwort. Die Schritte für iPhone, Mac, Android und Thunderbird stehen direkt darunter. Striche und Großschreibung im Passwort sind egal.

Findet die App den Kalender nicht von selbst, gib `https://plan.example.com/caldav/` ein.

## Gut zu wissen

- Im Kalender stehen alle Projekte, wenn die Person das Recht „Projekte lesen“ hat, genau wie in der App. Ohne dieses Recht ist er leer.
- Projekte ohne Dauer fehlen im Kalender.
- Wie schnell Änderungen erscheinen, bestimmt die Kalender-App. Sie fragt in Abständen nach.
- Ein App-Passwort öffnet nur den Kalender. Geht ein Gerät verloren, widerrufst du seines, die anderen gelten weiter. Es gilt sofort nicht mehr, schon geladene Termine bleiben aber auf dem Gerät.
- Wer sein Passwort ändert, behält seine App-Passwörter.
- Wird ein Konto gesperrt oder gelöscht, zeigt ihm auch der Kalender nichts mehr. Bei Konten aus Keycloak dauert das bis zu gut einer Stunde, siehe [unten](#konten-aus-keycloak).
- Nach 5 falschen Versuchen wartet ein Benutzername 5 Sekunden, danach immer länger, höchstens 60.

## Konten aus Keycloak

Der Server fragt etwa stündlich bei Keycloak nach, ob das Konto noch gilt, und jedes Mal, wenn die Person die App oder die Website öffnet. Hat es App-Passwörter, macht er das auch, wenn die Person sich abgemeldet oder lange nicht angemeldet hat. Dafür behält er ihr letztes [Token zum Nachfragen](server.md#anmeldung-über-keycloak), bis das letzte App-Passwort widerrufen ist.

- **Keycloak lehnt ab**, zum Beispiel weil das Konto gesperrt ist: Die App-Passwörter gelten nicht mehr. Sobald sich die Person wieder im Event Planner anmeldet, gelten dieselben weiter. In der Kalender-App muss sie nichts ändern, außer die App hat das Passwort verworfen.
- **Die Zugangsrolle fehlt:** Hat das Konto weder sie noch die Adminrolle, gelten die App-Passwörter nicht mehr, bis die Person eine davon hat und sich neu anmeldet. Trägt der lokale Admin eine andere Zugangsrolle ein, müssen sich alle ohne Adminrolle einmal neu anmelden.
- **Alle Sitzungen in Keycloak beendet:** Das sieht für den Server genauso aus wie eine Sperre. Auch dann reicht eine neue Anmeldung.
- **Keycloak ist nicht erreichbar:** Der Kalender läuft weiter, höchstens 14 Tage ab der letzten Bestätigung.
- **Der Server kann nicht nachfragen**, weil der Anmeldedienst kein dauerhaftes Token ausstellt oder die Anmeldung über Keycloak abgeschaltet oder auf einen anderen Anbieter umgestellt wurde: Auch dann gilt der Kalender noch höchstens 14 Tage und danach erst wieder nach einer neuen Anmeldung.

## Technisch

Grundlage ist [RFC 4791](https://www.rfc-editor.org/rfc/rfc4791).

| Adresse | Inhalt |
| --- | --- |
| `/.well-known/caldav` | leitet zum Einstieg weiter |
| `/caldav/` | Einstieg |
| `/caldav/<Konto>/` | die Person und ihre Kalender |
| `/caldav/<Konto>/projekte/` | der Kalender |
| `/caldav/<Konto>/projekte/<Projekt>.ics` | ein Termin |

- Änderungen erkennen Apps an `getctag` (ganzer Kalender) und `getetag` (einzelner Termin).
- `REPORT` kann `calendar-query` und `calendar-multiget`. Suchen lässt sich nach Zeitraum und Art des Eintrags, nicht nach Text. `free-busy-query` fehlt.
- Schreibversuche beantwortet der Server mit `403`. Zusätzlich meldet er in `current-user-privilege-set` nur das Leserecht, damit Apps gar nicht erst Bearbeiten anbieten.
- Ohne HTTPS antwortet er mit `403` statt mit `401`. So fragt die App gar nicht erst nach dem Passwort. Ausgenommen sind Anfragen an `localhost` ohne Proxy.
