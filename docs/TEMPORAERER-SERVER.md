# Temporärer Server

> **Stand:** Der Hauptserver stellt Ausweise aus, und Admins können den PC festlegen (#274). Einspringen kann der PC noch nicht. Die weiteren Teile stehen in #30.

Ist kein Hauptserver erreichbar, übernimmt nach 30 Sekunden ein festgelegter PC im lokalen Netz (E2). Dann ist niemand da, der Konten und Rechte kennt. Deshalb verteilt der Hauptserver vorher Ausweise, mit denen sich Gerät und PC gegenseitig prüfen.

## Ausweis

Jede angemeldete Desktop-App holt sich einen. Der Hauptserver unterschreibt ihn. Darin stehen:

- der öffentliche Schlüssel des Geräts, Konto, Name und Rechte
- wann er ausgestellt wurde und bis wann er gilt, nämlich 14 Tage (E3)
- der PC, der einspringen darf, mit seinem Schlüssel und seinen Projekten

| Wer prüft | Womit | Was |
| --- | --- | --- |
| Der PC | Ausweis, den das Gerät vorzeigt | Unterschrift des Hauptservers, Ablauf, Schlüssel des Geräts |
| Das Gerät | eigener Ausweis | Ablauf, und ob der Schlüssel des PCs darin steht |

Ein fremder PC hat den geheimen Schlüssel nicht. Dass er dieselbe Kennung oder Adresse nennt, nützt ihm nichts. Die Regeln stehen in `ep-core`, `device_pass.rs`, die Unterschriften in `ep-sync`, `device_pass.rs`.

Die App fragt beim Verbinden und danach alle 30 Sekunden mit `POST /api/device-pass` nach. Sie speichert den neuen Ausweis, wenn sich etwas geändert hat oder der alte mindestens eine Stunde alt ist. Mit der Anfrage beweist sie, dass ihr der Schlüssel gehört. Browser bekommen keinen Ausweis.

Unterschrieben ist der Text des Ausweises, so wie er übertragen wird. Neue Angaben brauchen deshalb keine neue Version: Ein älteres Programm prüft die Unterschrift und übergeht, was es nicht kennt.

## PC festlegen

Eine Oberfläche dafür gibt es noch nicht. Alle drei Anfragen sind nur für Admins:

| Anfrage | Angaben | Wirkung |
| --- | --- | --- |
| `GET /api/temp-server` | | zeigt alle Desktop-Apps, die sich schon gemeldet haben, und den festgelegten PC |
| `PUT /api/temp-server` | `device`, `projects` | legt PC und Projekte fest und ersetzt, was vorher galt |
| `DELETE /api/temp-server` | | danach springt kein PC mehr ein |

Auf dem PC muss die Desktop-App angemeldet sein. Endet die letzte Sitzung dieses Kontos, etwa durch eine Sperre, das Löschen oder 14 Tage ohne Verbindung, steht der PC nicht mehr in neuen Ausweisen. Nach der nächsten Anmeldung gilt er wieder. `is_signed_in` zeigt das an.

Server 2 bekommt die Auswahl mit. Die Liste der Apps bekommt er nicht, denn sie melden sich bei ihm selbst, sobald er Server 1 ist.

## Grenzen

- Ein ausgestellter Ausweis lässt sich nicht zurückrufen. Sperrt ein Admin ein Konto oder nimmt ein Recht weg, erfährt ein Gerät ohne Verbindung davon nichts, höchstens 14 Tage lang. Der lokale Admin kann es am temporären Server trotzdem ablehnen, und endgültig prüft der Hauptserver jede Änderung selbst.
- Wer die Uhr des PCs zurückstellt, verlängert dort abgelaufene Ausweise.
- Der PC kann nur weitergeben, was sein eigenes Konto sehen darf.
