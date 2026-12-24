# Event Planner

Eine App, mit der Teams Veranstaltungen technisch planen: Projekte, Dateien, Strom, DMX, Material und Packlisten an einem Ort. Sie läuft als Website und als App für Mac, Windows und Linux. Sie funktioniert auch ohne Internet und gleicht sich später wieder ab.

## Stand

Der Event Planner ist benutzbar, aber noch in Entwicklung. Der größte Teil der Anforderungen ist gebaut: Server, Website und Desktop-App laufen und gleichen sich ab. Eine offizielle Veröffentlichung gibt es noch nicht.

- **Mit echten Geräten noch nicht fertig geprüft:** Automatische Tests laufen bei jeder Änderung. Vieles muss aber noch auf echten Rechnern und Handys ausprobiert werden, zum Beispiel der [temporäre Server](https://github.com/WRDoll770/EventPlanner/issues/372), [Tempshare](https://github.com/WRDoll770/EventPlanner/issues/196) und [Benachrichtigungen](https://github.com/WRDoll770/EventPlanner/issues/374). [Alle offenen Tests mit echten Geräten](https://github.com/WRDoll770/EventPlanner/issues?q=is%3Aissue+is%3Aopen+in%3Atitle+echten)
- **Fehlt noch:** Beim Einplanen zählt [Material aus Projekten, die man nicht lesen darf](https://github.com/WRDoll770/EventPlanner/issues/484), noch nicht mit.
- **Ohne Hauptserver eingeschränkt:** Neue Dateien im Projekt warten auf dem Gerät. Ansehen und herunterladen lässt sich ohne Verbindung nur, was du in der Desktop-App [offline behältst](docs/ARCHITEKTUR.md#dateien-offline-behalten). In der Desktop-App ganz ohne Server gibt es [nur Ordner](https://github.com/WRDoll770/EventPlanner/issues/480). Über den temporären Server gleichen sich nur Projektdaten und der Projekt-Chat ab, etwa Aufgaben, Packliste, Strom und DMX. [Material und Wiki](https://github.com/WRDoll770/EventPlanner/issues/477) sind als Nächstes dran. Browser lesen dort nur mit.
- **Geht nicht:** Showfiles der grandMA3 einlesen. Der Weg führt über den [MVR-Export am Pult](crates/planner-core/README.md#was-sich-aus-dateien-auslesen-lässt-geprüft-am-21122026).

Alles Weitere steht in den [offenen Issues](https://github.com/WRDoll770/EventPlanner/issues).

## Loslegen

**Server und Website** laufen mit Docker:

```sh
git clone https://github.com/WRDoll770/EventPlanner.git
cd EventPlanner
EP_COMMIT=$(git rev-parse HEAD) docker compose up --detach --wait
docker compose logs | grep Einmalcode
```

Öffne danach <http://localhost:8080> und richte den Server mit dem Einmalcode ein. Andere Geräte brauchen eine Adresse mit HTTPS. Alles dazu steht in [docs/server.md](docs/server.md), Backups erklärt [docs/backup.md](docs/backup.md).

**Die Desktop-App** für Mac, Windows und Linux geht mit und ohne Server. Wo es fertige Pakete gibt und wie du sie selbst baust, steht in [crates/ep-app/README.md](crates/ep-app/README.md#fertige-pakete).

## Was die App können soll

Was davon noch fehlt, steht oben unter [Stand](#stand).

- **Projekte** mit Location, Dauer und optional einem 3D-Modell
- **Kalender:** Projekte als Datei exportieren oder in Kalender-Apps anzeigen, siehe [docs/KALENDER.md](docs/KALENDER.md)
- **Dateien** in Ordnern wie Licht, Ton und Video, mit Freigaben für Nutzer und nach außen
- **Tempshare:** Dateien kurz per QR-Code weitergeben, vor allem im lokalen Netz
- **Stromplaner:** Welches Gerät hängt an welcher Zuleitung, ohne sie zu überlasten? Das Ergebnis ist eine Planungshilfe, eine Elektrofachkraft muss den Plan prüfen.
- **DMX-Planer:** Adressen, Nodes und Kabelwege in 2D und 3D, mit Import aus MVR und GDTF
- **Material und Packliste:** Was ist wo, und ist es schon für ein anderes Projekt eingeplant?
- **Checkliste** mit allem, was im Projekt noch offen ist
- **Chat** in jedem Projekt und als Direktnachricht, mit Bildern, Sprachnachrichten und Dateien
- **GDTF-Share, Plugin-Share** für Lichtpult-Plugins **und Wiki**
- **Nutzerverwaltung,** in der Admins Rechte vergeben, dazu Owner, die das für ihr Projekt tun. Anmeldung mit lokalem Konto oder über OIDC, zum Beispiel Keycloak
- **Offline arbeiten:** Änderungen gleichen sich später ab. Bei Konflikten gilt der neueste Stand, oder eine Person mit dem Recht dazu entscheidet.
- **Eigener Server** mit Docker, auf Wunsch mit einem [zweiten](docs/ZWEITER-SERVER.md), der bei einem Ausfall übernimmt. Ist keiner erreichbar, springt ein PC als [temporärer Server](docs/TEMPORAERER-SERVER.md) im lokalen Netz ein.

Die vollständigen Vorgaben stehen in [docs/ANFORDERUNGEN.md](docs/ANFORDERUNGEN.md), das technische Konzept in [docs/ARCHITEKTUR.md](docs/ARCHITEKTUR.md).

## Mitarbeiten

Alle offenen Aufgaben stehen in den [Issues](https://github.com/WRDoll770/EventPlanner/issues). Jedes Issue lässt sich einzeln bearbeiten.

### Mit Claude Code

1. Repository holen. Mit Schreibzugriff klonst du es direkt, sonst erstellst du auf GitHub zuerst einen Fork und klonst diesen.

   ```sh
   git clone https://github.com/WRDoll770/EventPlanner.git
   cd EventPlanner
   claude
   ```

2. Diesen Text an Claude schicken und die Nummer anpassen:

   > Lies CLAUDE.md und bearbeite Issue #12. Prüfe zuerst, ob schon jemand daran arbeitet. Zeig mir vor dem Pull Request, was du geändert hast.

   Noch kein Issue ausgesucht? Dann so:

   > Lies CLAUDE.md und schlag mir drei offene Issues vor, an denen noch niemand arbeitet. Fang erst an, wenn ich eins ausgewählt habe.

3. Das Ergebnis selbst ansehen und ausprobieren. Danach kann Claude den Pull Request öffnen.
4. Auf die Prüfung warten. Gemergt wird zentral, bitte nicht selbst mergen. Fehlt noch etwas, steht es im Pull Request. Dann diesen Text an Claude schicken:

   > Lies die Rückmeldungen im Pull Request #34 und bessere im selben Branch nach.

Claude Code liest die Regeln in [CLAUDE.md](CLAUDE.md) beim Start automatisch. Claude im Web unter [claude.ai/code](https://claude.ai/code) geht genauso: Repository auswählen und denselben Text schicken.

### Ohne Claude

Die Regeln in [CLAUDE.md](CLAUDE.md) gelten für alle: Issue übernehmen, eigener Branch, Tests, Pull Request.

### Bauen und testen

Du brauchst [Rust über rustup](https://rustup.rs). Die passende Version lädt es beim ersten Aufruf selbst.

```sh
cargo test --workspace
```

Welche Prüfungen vor einem Pull Request durchlaufen müssen, steht in [CLAUDE.md](CLAUDE.md#prüfungen). GitHub führt sie bei jedem Pull Request automatisch aus.

## Fragen und Ideen

Bitte als [Issue](https://github.com/WRDoll770/EventPlanner/issues/new) schreiben. Das Repository ist öffentlich. Echte Kundendaten, Showfiles, Adressen und Passwörter gehören nicht hinein.

## Lizenz

Event Planner ist Open Source unter der [GNU Affero General Public License 3.0](LICENSE) (`AGPL-3.0-only`). Du darfst die App nutzen, ändern und weitergeben. Wer eine geänderte Version weitergibt oder anderen über ein Netzwerk anbietet, muss ihnen auch deren Quelltext unter derselben Lizenz anbieten.
