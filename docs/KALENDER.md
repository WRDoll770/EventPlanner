# Projekte im Kalender (CalDAV)

Der Server zeigt Projekte in jeder Kalender-App, die CalDAV kann. Jedes Projekt ist ein ganztägiger Termin mit Name, Location und Notiz. Ändern lassen sich Projekte nur im Event Planner.

## Einrichten

Du brauchst einen Server, der über HTTPS erreichbar ist, siehe [server.md](server.md#von-anderen-geräten-erreichen).

1. Leg für jedes Gerät ein eigenes App-Passwort an. In der App geht das noch nicht, nur über die Schnittstelle:

   ```sh
   curl --json '{"name": "Kim", "password": "dein Passwort"}' --cookie-jar cookies https://plan.example.com/api/session
   curl --json '{"label": "Handy"}' --cookie cookies https://plan.example.com/api/app-passwords
   rm cookies
   ```

   Die Antwort enthält Benutzername und Passwort. Das Passwort zeigt der Server nur dieses eine Mal.
2. Füge in der Kalender-App ein CalDAV-Konto hinzu, mit der Adresse des Servers und diesen beiden Angaben. Striche und Großschreibung im Passwort sind egal.

Findet die App den Kalender nicht von selbst, gib `https://plan.example.com/caldav/` ein.

## Gut zu wissen

- Alle mit einem Konto sehen alle Projekte, genau wie in der App.
- Projekte ohne Dauer fehlen im Kalender.
- Wie schnell Änderungen erscheinen, bestimmt die Kalender-App. Sie fragt in Abständen nach.
- Ein App-Passwort öffnet nur den Kalender. Geht ein Gerät verloren, widerrufst du seines, die anderen gelten weiter. Es gilt sofort nicht mehr, schon geladene Termine bleiben aber auf dem Gerät.
- Wer sein Passwort ändert, behält seine App-Passwörter.
- Nach 5 falschen Versuchen wartet ein Benutzername 5 Sekunden, danach immer länger, höchstens 60.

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
