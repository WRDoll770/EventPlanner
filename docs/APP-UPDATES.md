# Updates der Desktop-App

Die App fragt beim Start und danach alle sechs Stunden den Server, bei dem sie angemeldet ist. Hat er einen neueren Stand, erscheint in der Seitenleiste der Knopf „Update“. Ein Klick lädt das Paket, prüft die Unterschrift, installiert es und startet die App neu. Alles Eingegebene liegt da schon in der Datenbank auf dem Rechner, auch wenn es noch nicht auf dem Server ist.

Ohne die [Einrichtung](#einmal-einrichten) unten gibt es keine Updates. Alles andere geht trotzdem.

## Warum das sicher ist

- Jedes Paket ist mit einem privaten Schlüssel unterschrieben. Den öffentlichen Teil trägt die App fest in sich. Weder der Server noch jemand im Netz kann ihr ein anderes Paket unterschieben.
- Mitunterschrieben ist der Stand, zum Beispiel `0.1.0+1766448000`: die Version und der Zeitpunkt des Commits. Ein altes Paket lässt sich deshalb nicht als neu ausgeben, und ältere bietet die App gar nicht erst an.
- Der private Schlüssel liegt nur als Geheimnis bei GitHub und beim Projektinhaber, nie im Repository und nie auf dem Server. Bei GitHub bekommt ihn nur ein eigener Job auf `main`. Andere Branches kommen nicht an ihn heran, auch nicht mit einem geänderten Ablauf.
- Das Cookie der Anmeldung geht nur an den eigenen Server. Weiterleitungen folgt die App nicht.

Wer den Schlüssel hat, kann allen Apps etwas unterschieben. Geht er verloren, nehmen die installierten Apps keine Updates mehr an. Dann muss jede Person die App einmal von Hand neu installieren.

## Einmal einrichten

Das macht der Projektinhaber, denn dafür braucht es Admin-Rechte im Repository.

1. Schlüssel auf dem eigenen Rechner erzeugen und ein Passwort dafür wählen:

   ```sh
   npx @tauri-apps/cli@2.13.1 signer generate -w event-planner-updates.key
   ```

2. Datei und Passwort im Passwortmanager sichern.
3. Auf GitHub unter Settings > Environments die Umgebung `app-updates` anlegen, falls es sie noch nicht gibt. Unter „Deployment branches and tags“ „Selected branches and tags“ wählen und nur `main` hinzufügen.
4. In dieser Umgebung unter „Environment secrets“ eintragen, nicht bei den Geheimnissen des Repositorys:

   | Name | Inhalt |
   | --- | --- |
   | `TAURI_SIGNING_PRIVATE_KEY` | Inhalt von `event-planner-updates.key` |
   | `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | das Passwort |

5. Unter Settings > Secrets and variables > Actions > Variables die Variable `EP_UPDATE_KEY` mit dem Inhalt von `event-planner-updates.key.pub` anlegen. Dieser Teil ist öffentlich.
6. Den nächsten Lauf von „Desktop-App“ auf `main` abwarten. Der Job „Update unterschreiben“ prüft, ob beide Schlüssel zusammengehören. Ist er grün, die beiden Dateien vom Rechner löschen.

Erst Apps, die danach gebaut sind, kennen den Schlüssel. Sie muss jede Person einmal von Hand installieren.

## Update auf den Server bringen

Nach jeder Änderung an `main` baut der Ablauf [Desktop-App](https://github.com/WRDoll770/EventPlanner/actions/workflows/desktop.yml) die Pakete, probiert ein Update auf jedem System aus und unterschreibt die Pakete dann. Das Ergebnis hängt 14 Tage lang als `app-updates-<Commit>` an dem Lauf.

1. Diese Datei herunterladen und den Inhalt nach `app-updates/` im Hauptordner entpacken. Ein älteres Update dort vorher löschen.
2. Das Docker-Bild bauen und den Server neu starten, siehe [server.md](server.md#starten).

Beim Start steht im Protokoll, welchen Stand Apps von diesem Server bekommen. Passen die Dateien nicht zusammen, steht dort der Grund. Der Server läuft dann ohne Updates.

Ohne Docker nennt `EP_APP_DIR` den Ordner mit `updates.json`.

Bei [zwei Hauptservern](ZWEITER-SERVER.md) kommt das neue Bild zuerst auf Server 2 und dann auf Server 1.

## Was sich aktualisieren lässt

| System | Paket | Hinweis |
| --- | --- | --- |
| Windows | Installationsprogramm (`.exe`) | |
| macOS | App aus dem `.dmg`, für Apple- und Intel-Prozessoren | Die App muss aus dem `.dmg` herausgezogen sein, zum Beispiel nach „Programme“. |
| Linux | `.AppImage` und `.deb`, nur x86-64 | Beim `.deb` fragt das System nach dem Passwort. |

Solange ein PC der [temporäre Server](TEMPORAERER-SERVER.md) ist, lehnt er Updates ab, weil der Neustart alle anderen trennen würde. Auch wer gerade Dateien teilt, muss das erst beenden.

Selbst gebaute Apps kennen ihren Stand nur mit `EP_COMMIT_TIME` und den Schlüssel nur mit `EP_UPDATE_KEY`, beides beim Übersetzen. Fehlt eins davon, suchen sie keine Updates.

## Schnittstelle

| Anfrage | Wer | Antwort |
| --- | --- | --- |
| `GET /api/app-update` | Angemeldete | der angebotene Stand mit Paketen und Unterschriften, oder `204` ohne Pakete |
| `GET /api/app-update/<Datei>` | Angemeldete | ein Paket. Nur Dateien, die in `updates.json` stehen |

`updates.json` schreibt `scripts/sign-packages.sh`:

```json
{
  "release": "0.1.0+1766448000",
  "commit": "1a2b3c4",
  "packages": {
    "windows-x86_64-nsis": { "file": "event-planner_1a2b3c4.exe", "signature": "…" }
  }
}
```

## Prüfen

- `scripts/test-app-update.sh` baut zwei Stände mit einem eigenen Schlüssel, installiert den alten, klickt auf „Update“ und prüft, dass danach der neue läuft und alle Daten da sind. GitHub macht das nach jedem Merge auf Linux, macOS und Windows, und von Hand gestartet auch für andere Branches.
- Der Klicktest der App prüft, dass sie veränderte Pakete, alte Pakete mit neuer Nummer und ältere Stände ablehnt.
