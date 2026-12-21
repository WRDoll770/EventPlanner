# planner-core

Rechenkern des Strom- und DMX-Planers. Er arbeitet ohne Netz, Uhr und Dateizugriff und lässt sich in Server, Desktop-App und Website verwenden.

**Die Ergebnisse sind eine Planungshilfe. Eine Elektrofachkraft muss den Plan prüfen.** Darauf muss auch jede Oberfläche hinweisen, die diesen Kern nutzt.

| Modul | Aufgabe |
| --- | --- |
| `model` | Projekt mit Geräten, Zuleitungen, Nodes, DMX-Linien und Einstellungen |
| `power` | Ströme, Phasen, Reserve und Schieflast berechnen, Geräte auf Stromkreise verteilen |
| `dmx` | Adressen prüfen und vergeben, Linien und Kabellängen vorschlagen |
| `import` | `.mvr` und `.gdtf` einlesen |

`report` wertet ein Projekt vollständig aus und sammelt alle Meldungen, Fehler zuerst.

## Was sich aus Dateien auslesen lässt (geprüft am 21.12.2026)

| Quelle | Auslesbar | Nicht oder nur unsicher |
| --- | --- | --- |
| MVR | Name, Nummer, Position, DMX-Modus, Adressen, GDTF-Dateien, DMX-Kabel | Keine Leistung in Watt. Kabelverbindungen sieht die Norm vor, aber nicht jedes Programm schreibt sie. Stromkabel werden nicht übernommen. |
| GDTF | Kanalzahl je Modus und Break, auch bei Geometrie-Verweisen | Die Leistung des Geräts (`WiringObject/ElectricalPayLoad`, `CosPhi`) und der Lichtquelle (`Beam/PowerConsumption`) dürfen fehlen. Fehlt sie, bleibt sie leer. Der Vorgabewert der Norm von 1000 W je Lichtquelle zählt nicht als Angabe, auch wenn er in der Datei steht. Scheinwerfer mit echten 1000 W muss man deshalb von Hand eintragen. |
| GrandMA3 `.show` | Nichts, es wurde keine öffentliche Beschreibung gefunden | Umweg: den Patch am Pult als MVR exportieren. |

Quellen: [MVR-Norm](https://github.com/mvrdevelopment/spec/blob/main/mvr-spec.md) (DIN SPEC 15801), [GDTF-Norm](https://github.com/mvrdevelopment/spec/blob/main/gdtf-spec.md) (DIN SPEC 15800), [MVR-Export in GrandMA3](https://help.malighting.com/grandMA3/2.5/HTML/patch_mvr.html).

## Rechenregeln Strom

U ist die eingestellte Spannung zwischen Außenleiter und Neutralleiter.

- Einphasig: I = P ÷ (U · cos φ), auf einer Phase
- Dreiphasig: I = P ÷ (3 · U · cos φ), auf jeder der drei Phasen. Das entspricht P = √3 · U<sub>LL</sub> · I · cos φ mit U<sub>LL</sub> = √3 · U. Quelle mit Rechenbeispiel: [Übungsblatt Dreiphasenwechselstrom](https://eee.elektronikschule.de/~baeurle/ftat3/mek/ub_dreiphasenwechselstrom.pdf), Aufgaben 2c und 4c
- Dreiphasige Geräte (`FixtureType::three_phase`) hängen nur an Drehstromanschlüssen (`Feed::three_phase_outlets`, Kennung `<Zuleitung>/3P/<Nummer>`), einphasige nur an Stromkreisen (`<Zuleitung>/L<Phase>/<Nummer>`). Alles andere wird als Fehler gemeldet und nicht mitgerechnet.

## Annahmen

Alle Werte stehen in `model::Settings` und sind änderbar:

- 230 V, cos φ 0,9, 20 % Reserve, 100 % Gleichzeitigkeit (wirkt nur auf die Zuleitung)
- Warnung ab 25 % Schieflast
- höchstens 24 Geräte und 300 m je DMX-Linie, 1 m Zugabe je Kabel, Kabelweg entlang der Achsen

Sie sind gewählt und nicht aus einer Norm abgeleitet. Die beiden DMX-Grenzen folgen Hinweisen von Enttec zu [Geräten](https://support.enttec.com/dmx/dmx-basics/how-many-fixtures-on-one-dmx-line) und [Länge](https://support.enttec.com/dmx/dmx-basics/how-far-can-you-run-dmx-cable) je Linie.

## Grenzen

- Nicht geprüft werden Einschaltströme, Spannungsfall, Leitungsquerschnitte, Selektivität, Fehlerstromschutz und Oberschwingungen im Neutralleiter.
- Dreiphasige Geräte gelten als symmetrisch. Ungleiche Lasten innerhalb eines Geräts werden nicht abgebildet, und GDTF-Dateien werden nicht darauf geprüft: Die Anschlussart gibt man je Gerätetyp an.
- Die Vorschläge sind Näherungen. Sie sollen die eingestellten Grenzen einhalten und werden darauf mit Zufallsfällen getestet, finden aber nicht immer die beste Lösung. Bleibt ein Gerät offen, kann eine Verteilung von Hand trotzdem gelingen.

## DMX-Kabel aus MVR

Aus Verbindungen (`Connection`) werden DMX-Linien, wenn alles eindeutig ist:

- Der Anschluss ist in der GDTF-Datei als DMX gekennzeichnet, und Eingang und Ausgang sind zu unterscheiden.
- Die Geräte bilden eine Kette ohne Verzweigung und ohne Schleife und haben genau ein gemeinsames Universum.
- Beginnt die Kette an einem Objekt ohne DMX-Kanäle (Node, Splitter, Pult), wird daraus ein Node. Ist keines eingezeichnet, bleibt der Node der Linie leer und muss zugeordnet werden.

Übernommene Linien sind gesperrt, damit ein automatischer Vorschlag sie nicht ersetzt. Alles andere steht mit Grund in `Import::skipped_connections`. Aus einer Kette mit einem Problem wird nichts übernommen.

## Tests

`cargo test -p planner-core`. Alle Testdateien erzeugen die Tests selbst. Es liegen keine fremden MVR- oder GDTF-Dateien im Repository.
