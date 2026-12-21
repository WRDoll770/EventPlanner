# Architektur (Entwurf)

> Dieser Entwurf ist noch nicht freigegeben. Bitte nichts, das auf einer offenen Entscheidung beruht, ohne Rückfrage im Issue fest einbauen.

## Grundideen

- Jedes Gerät speichert zuerst lokal und sendet danach. Eine Änderung gilt erst als endgültig gesichert, wenn der Hauptserver sie bestätigt hat.
- Hauptserver, temporärer Server und Apps nutzen denselben Kern. Der temporäre Server ist die normale App mit eingeschalteter Serverfunktion und bestätigt nur vorläufig.
- Geräte erkennen sich am Schlüssel, nicht an der Adresse.
- Gespeichert wird eine Liste von Änderungen, der sichtbare Stand wird daraus berechnet. Unterlegene Stände bleiben im Verlauf.

## Geplante Pakete

| Paket | Aufgabe |
| --- | --- |
| `ep-core` | Zusammenführen, Konflikte, Rechte und Zustände, ohne Netz, Uhr oder Dateizugriff |
| `planner-core` | Strom- und DMX-Planung, Import aus MVR und GDTF. [Vorhanden](../crates/planner-core/README.md), ohne Oberfläche |
| `ep-store` | Datenbank und Dateiablage |
| `ep-sync` | Protokoll, Verbindungen, Weiterleitung über andere Geräte |
| `ep-sync-model` | Modell des Abgleichs zum Prüfen, kein Teil der App. Siehe [ABGLEICH-MODELL.md](ABGLEICH-MODELL.md) |
| `ep-server` | HTTP-Schnittstelle, Website, Anmeldung, Backups, Updates |
| `ep-discovery` | Suche im lokalen Netz |
| `ep-app` | Desktop-App |
| `ep-web` | Website |

## Vorgeschlagene Bausteine

| Zweck | Vorschlag |
| --- | --- |
| Server | `axum` auf `tokio`, Live-Meldungen über WebSocket |
| Datenbank | SQLite über `sqlx` |
| Desktop-App und Updates | Tauri 2 mit Updater |
| Suche im Netz | `mdns-sd` |
| Verschlüsselung | `rustls` |
| Anmeldung | `openidconnect`, lokale Passwörter mit `argon2` |
| Dateiablage nach Prüfsumme | `blake3` |
| Tests und Beweise | `proptest`, `kani`, `stateright` |

Versionen bitte beim Einbauen prüfen.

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

## Checkliste

Die offenen Punkte eines Projekts werden immer neu aus den Daten berechnet, siehe `crates/ep-core/src/checklist.rs`. Gespeichert werden nur eigene Aufgaben und Bestätigungen mit „Passt so“. Eine Bestätigung gilt für genau eine Ursache. Ändert sich diese, ist der Punkt wieder offen. Konflikte, eigene Aufgaben und eine fehlende Projektdauer lassen sich nicht bestätigen.

Strom- und DMX-Planer melden ihre Punkte als `PlannerPoint` und legen selbst fest, welche man bestätigen darf.

## Getroffene Entscheidungen

- **E1 (21.12.2026):** Am temporären Server können die Apps alles. Der Browser arbeitet dort nur bei bestehender Verbindung und speichert nichts offline.
- **E2 (21.12.2026):** Der festgelegte PC übernimmt nach 30 Sekunden ohne Hauptserver von selbst.
- **E3 (21.12.2026):** Ein Gerät bleibt ohne Hauptserver 14 Tage angemeldet.
- **E4 (21.12.2026):** Widersprechen sich zwei Admins, werden alle Berechtigten gefragt. Die erste Entscheidung, die den Hauptserver erreicht, gilt.
- **E5 (21.12.2026):** Gäste ohne Konto dürfen am temporären Server nur lesen und nur in freigegebenen Projekten.
- **E6 (21.12.2026):** Der Hauptserver braucht eine eigene Domain, damit HTTPS funktioniert.
- **E7 (21.12.2026):** Material wird als Stückzahl geführt. Einzelne Geräte bekommen nur wo nötig zusätzlich eine Seriennummer.

## Reihenfolge

1. `ep-core` mit Datenmodell, Konfliktregeln, Rechten und Beweisen
2. Hauptserver und eine App mit Speichern, Abgleich und lokaler Anmeldung. Parallel ein Versuch zur Netzsuche und Schlüsselprüfung auf Mac, Windows und Linux.
3. Keycloak, Auswahl bei Konflikten, Dateien und Backups
4. Temporärer Server mit Annehmen, Rauswerfen und Rückgabe
5. Weiterleitung über andere Geräte, danach Updates vom Server
