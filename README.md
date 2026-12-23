# Event Planner

Eine App, mit der Teams Veranstaltungen technisch planen: Projekte, Dateien, Strom, DMX, Material und Packlisten an einem Ort. Sie läuft als Website und als App für Mac, Windows und Linux. Sie funktioniert auch ohne Internet und gleicht sich später wieder ab.

**Stand:** Das Projekt beginnt gerade. Es gibt noch keine benutzbare Version.

Der Server startet schon als Docker-Container, kann aber noch nicht viel: [docs/server.md](docs/server.md). Wie du Backups einrichtest und wiederherstellst, steht in [docs/backup.md](docs/backup.md).

## Was die App können soll

- **Projekte** mit Location, Dauer und optional einem 3D-Modell
- **Dateien** in Ordnern wie Licht, Ton und Video, mit Freigaben für Nutzer und nach außen
- **Stromplaner:** Welches Gerät hängt an welcher Zuleitung, ohne sie zu überlasten?
- **DMX-Planer:** Adressen, Nodes und Kabelwege in 2D und 3D, mit Import aus MVR und GDTF
- **Material und Packliste:** Was ist wo, und ist es schon für ein anderes Projekt eingeplant?
- **Checkliste** mit allem, was im Projekt noch offen ist
- **GDTF-Share, Plugin-Share** für Lichtpult-Plugins **und Wiki**
- **Nutzerverwaltung,** in der Admins Rechte vergeben, dazu Owner, die das für ihr Projekt tun
- **Eigener Server** mit Docker, dazu ein temporärer Server im lokalen Netz, falls der Hauptserver ausfällt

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
