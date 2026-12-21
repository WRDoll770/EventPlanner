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

## Zwei Hauptserver

Der zweite Hauptserver ist optional. „Hauptserver“ meint in den übrigen Abschnitten Server 1.

- **Reihenfolge der Geräte:** Server 1, dann Server 2, dann der temporäre Server im lokalen Netz. Der temporäre Server startet erst, wenn 30 Sekunden lang keiner der beiden erreichbar ist.
- **Nur Server 1 bestätigt endgültig.** Server 2 hält eine vollständige Kopie. Erreicht er Server 1, leitet er alles weiter. Erreicht er ihn nicht, nimmt er Änderungen an und bestätigt sie vorläufig, wie der temporäre Server.
- **Warum:** Zwei Server allein können einen Ausfall nicht von einer gestörten Leitung unterscheiden. Bestätigten beide endgültig, gäbe es zwei Wahrheiten.
- **Geräte** leeren den Postausgang erst nach der Bestätigung von Server 1. Kommt sie über Server 2, muss das Gerät ihre Unterschrift prüfen können. Bestätigte Änderungen behalten sie 30 Tage, falls Server 1 vor der Übertragung an Server 2 verloren geht.
- **Serverliste:** Adressen, Schlüssel und Rollen beider Server stehen in einer unterschriebenen Liste mit fortlaufender Nummer (`term`). Die höchste Nummer gilt. Erfährt ein früherer Server 1 von einer höheren Nummer, bestätigt er nichts mehr endgültig und liefert Fehlendes nach.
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

Offen, bis zur Antwort gilt der Vorschlag:

| Nr. | Frage | Vorschlag |
| --- | --- | --- |
| E9 | Was dürfen Admins, während Server 2 einspringt? | Sperren und rauswerfen sofort. Neue Rechte und Konten erst wieder mit Server 1. |
| E10 | Liegen beide Server unter derselben Domain? | Ja, als zwei Unteradressen, sonst ist im Browser nach dem Wechsel eine neue Anmeldung nötig. |

## Konflikte

Ein Konflikt entsteht nur, wenn zwei Personen dasselbe Feld geändert haben, ohne die Änderung der anderen zu kennen.

| Beteiligte | Ergebnis |
| --- | --- |
| Nutzer und Nutzer | Der neueste Stand gilt, der andere liegt im Verlauf. |
| Nutzer und Admin | Der Admin wird gefragt. Bis dahin gilt sein Wert vorläufig. |
| Admin und Admin | Alle Berechtigten werden gefragt. Die erste Entscheidung, die den Hauptserver erreicht, gilt (offen, E4). |

## Getroffene Entscheidungen

- **E1 (21.12.2026):** Am temporären Server können die Apps alles. Der Browser arbeitet dort nur bei bestehender Verbindung und speichert nichts offline.
- **E2 (21.12.2026):** Der festgelegte PC übernimmt nach 30 Sekunden ohne Hauptserver von selbst.
- **E7 (21.12.2026):** Material wird als Stückzahl geführt. Einzelne Geräte bekommen nur wo nötig zusätzlich eine Seriennummer.

## Offene Entscheidungen

| Nr. | Frage | Vorschlag |
| --- | --- | --- |
| E3 | Wie lange bleibt ein Gerät ohne Hauptserver angemeldet? | 14 Tage |
| E4 | Was gilt, wenn zwei Admins sich widersprechen? | Es wird gefragt, die erste Entscheidung gilt. |
| E5 | Dürfen Gäste ohne Konto am temporären Server mitarbeiten? | Nur lesen, nur in freigegebenen Projekten. |
| E6 | Braucht der Hauptserver eine eigene Domain? | Ja, für HTTPS. |

## Reihenfolge

1. `ep-core` mit Datenmodell, Konfliktregeln, Rechten und Beweisen
2. Hauptserver und eine App mit Speichern, Abgleich und lokaler Anmeldung. Parallel ein Versuch zur Netzsuche und Schlüsselprüfung auf Mac, Windows und Linux.
3. Keycloak, Auswahl bei Konflikten, Dateien und Backups
4. Temporärer Server mit Annehmen, Rauswerfen und Rückgabe
5. Weiterleitung über andere Geräte, danach Updates vom Server
6. Zweiter Hauptserver, möglich ab Schritt 3. Das Modell dafür wird vor dem Bau des Abgleichs geprüft.
