# Konzept: Plugins und Plugin-Share

> **Stand:** Vom Projektinhaber freigegeben am 21.12.2026 (#58). Gebaut ist davon noch nichts. Die [Entscheidungen P1 bis P7](#10-getroffene-entscheidungen) gelten, die Arbeit ist in [Folgeaufgaben](#11-folgeaufgaben) aufgeteilt.

Vorgegeben ist nur, dass es einen Plugin-Share gibt ([Anforderungen, Abschnitt 7](../ANFORDERUNGEN.md)). Alles andere legt dieses Konzept fest.

## 1. Kurzfassung

- **Ein Plugin rechnet, es greift nicht zu.** Es bekommt eine Kopie ausgewählter Daten und gibt einen Bericht oder Änderungsvorschläge zurück. Es kann von sich aus nichts lesen, speichern oder senden.
- **Der Mensch entscheidet.** Die App zeigt jeden Vorschlag an. Erst nach „Übernehmen“ wird daraus eine normale Änderung mit den Rechten dieser Person. Der Server prüft sie wie jede andere.
- **Technik:** Plugins sind WebAssembly-Module. Ausgeführt werden sie vom Interpreter `wasmi`, der selbst als WebAssembly in einem abgeschotteten Bereich der Oberfläche läuft. Das ist auf Website und Desktop gleich und funktioniert ohne Internet.
- **Verteilung:** Jeder Server hat seinen eigenen Share. Hochgeladenes ist erst installierbar, wenn ein Admin es freigegeben hat. Autor und Freigabe werden durch Unterschriften geprüft.
- **Notbremse:** Ein Admin kann eine Version oder ein ganzes Plugin sperren. Geräte ohne Verbindung erfahren das erst beim nächsten Abgleich.

## 2. Wofür Plugins nützlich sind

| Beispiel | Bekommt | Liefert |
| --- | --- | --- |
| **Geräteliste einlesen:** CSV-Liste eines Verleihers übernehmen | eine vom Nutzer ausgewählte Datei | Vorschläge für neues Material |
| **Packliste ergänzen:** nach eigenen Regeln, etwa ein Ersatzkabel je zehn Scheinwerfer | Packliste und Material | Vorschläge für die Packliste |
| **Hausregeln prüfen:** zum Beispiel „Jedes Gerät braucht einen Standort“ | Material und Projektdaten | Bericht mit Hinweisen |
| **Bericht erstellen:** Ladeliste nach Fahrzeug oder Lagerort sortieren | Packliste | Bericht zum Ansehen und Drucken |
| **Für andere Programme ausgeben:** Kanalliste im Format eines anderen Werkzeugs | DMX-Plan | eine Datei zum Speichern |

**Vorerst nicht möglich:** eigene Oberflächen, dauerhaft im Hintergrund laufen, Internetzugriff, Live-Steuerung von DMX sowie Eingriffe in Anmeldung, Rechte oder Abgleich. Jeder dieser Punkte würde die Abschottung deutlich schwächen und bräuchte ein eigenes Konzept.

Plugins ersetzen auch nicht die eingebauten Berechnungen. Betrifft ein Ergebnis den Strom, zeigt die App denselben Hinweis wie im Stromplaner: Eine Elektrofachkraft muss den Plan prüfen.

## 3. Welche Abschottung?

### Vergleich

| Möglichkeit | Abschottung | Website und Desktop gleich? | Bewertung |
| --- | --- | --- | --- |
| **`wasmi` als WebAssembly in der Oberfläche** | Zwei Schichten: Interpreter und WebAssembly des Browsers. Dazu ein Bereich ohne Zugriff auf die App. | Ja | **Gewählt.** Langsamer, aber ein einziger Weg mit starken Grenzen. |
| `wasmtime` in der Desktop-App | Gut, aber eine Schicht. Übersetzt Plugins in Maschinencode, Fehler dabei können die Abschottung aufheben. | Nein, die Website braucht eine zweite Lösung. | Zweite Wahl, falls Plugins viel mehr Leistung brauchen. |
| Plugin direkt in der WebAssembly-Umgebung des Browsers | Gut, eine Schicht | Ja | Schneller. Es fehlt eine Rechengrenze, die überall gleich ist, stoppen geht nur von außen nach Zeit. |
| JavaScript in abgeschottetem `iframe` | Hängt ganz an den Einstellungen des Browsers | Ja | Nicht empfohlen. Mehr Angriffsfläche, und Geschriebenes soll Rust sein. |
| Skriptsprache wie Lua in der App | Muss durch Weglassen gefährlicher Funktionen selbst gebaut werden | Teilweise | Nicht empfohlen. Eine vergessene Funktion genügt. |
| Deno als eigener Prozess | Einstellbare Rechte. Deno selbst [rät bei fremdem Code zu weiteren Schichten](https://docs.deno.com/runtime/fundamentals/security). | Nein | Nicht empfohlen. Große zusätzliche Laufzeit. |
| Native Bibliothek (`.dll`, `.so`, `.dylib`) | Keine | Nein | Ausgeschlossen. Das Plugin dürfte alles, was die App darf. |

### Warum `wasmi`

- WebAssembly hat [von sich aus keinen Zugriff auf Betriebssystem oder Ein- und Ausgabe](https://docs.wasmtime.dev/security.html). Ein Modul kann nur Funktionen aufrufen, die man ihm gibt. Wir geben ihm keine.
- `wasmi` ist in Rust geschrieben, steht unter MIT oder Apache 2.0 und [wurde in älteren Fassungen (0.31.0 und 0.36.0 bis 0.38.0) zweimal extern geprüft](https://github.com/wasmi-labs/wasmi#security-audits). Aktuell ist 2.0.6 vom 11.12.2026 ([crates.io](https://crates.io/crates/wasmi)). Für diese Version kennen wir keine externe Prüfung.
- Es zählt Rechenschritte mit („fuel“). Eine Endlosschleife endet damit immer.
- Es erzeugt keinen Maschinencode. Diese Fehlerart hat `wasmtime` 2026 mehrfach getroffen: Im [April](https://bytecodealliance.org/articles/wasmtime-security-advisories) und im [Dezember](https://corgea.com/research/wasmtime-51-0-1-cranelift-spillslot-jump-offset-sandbox-escapes-december-2026) wurden kritische Fehler behoben, durch die ein Modul ausbrechen konnte.

**`wasmi` ist nicht fehlerfrei.** [CVE-2025-66627](https://github.com/advisories/GHSA-g4v2-cjqp-rfmq) war ein schwerer Speicherfehler, den ein Modul auslösen konnte, behoben unter anderem in 1.0.1. Darum läuft `wasmi` hier selbst als WebAssembly: Ein solcher Fehler bliebe im Speicher dieser inneren Umgebung und erreichte die App nicht direkt.

### Schichten

1. Das Plugin läuft in `wasmi`, ohne eine einzige Funktion von außen.
2. `wasmi` läuft als WebAssembly in einem eigenen Worker. Die App kann ihn jederzeit beenden, die Oberfläche bleibt bedienbar.
3. Der Worker liegt in einem `iframe` mit `sandbox="allow-scripts"`, also ohne Zugriff auf Speicher und Anmeldung der App. Eine Inhaltsrichtlinie (CSP) sperrt das Netz.
4. Die App nimmt nur Daten im festen Format an und prüft sie wie Eingaben eines Unbekannten.

Schicht 3 ist noch nicht ausprobiert. Folgeaufgabe C (#91) muss sie in den üblichen Browsern und in der Desktop-App nachweisen. Das Konzept setzt außerdem voraus, dass die Desktop-App ihre Oberfläche in einer Web-Ansicht zeigt, wie mit Tauri 2 vorgeschlagen. Fällt die Wahl anders aus, läuft `wasmi` dort in einem eigenen Prozess mit entzogenen Rechten.

### Kurzer Versuch

Ein Wegwerfprogramm mit `wasmi` 2.0.6 hat die wichtigsten Annahmen geprüft (21.12.2026, Linux-Container, Node 22 statt Browser, wenige Läufe). Die Zeiten sind nur eine Größenordnung.

| Testmodul | Ergebnis |
| --- | --- |
| Endlosschleife, Grenze 1 Milliarde Rechenschritte | abgebrochen, direkt nach 1,2 s, als WebAssembly nach 10,3 s |
| Speicher immer weiter vergrößern, Grenze 64 MiB | abgebrochen |
| 4 GiB Speicher beim Start verlangen | startet nicht |
| Funktion `fetch` von außen verlangen | startet nicht |
| Endlose Selbstaufrufe | abgebrochen |
| Bis 100 Millionen zählen | direkt 0,4 s, als WebAssembly 3,4 s |

Die zusätzliche Schicht kostet hier also etwa das Neunfache an Zeit. Für Listen und Berichte halten wir das für vertretbar, für große Simulationen nicht.

## 4. Berechtigungen

Eine Berechtigung bedeutet: Diese Daten legt die App dem Plugin beim Start vor. Es gibt keine Funktion, mit der es weitere nachfordern kann.

| Berechtigung | Anzeige für Nutzer |
| --- | --- |
| `project.read` | Name, Zeitraum und Location dieses Projekts sehen |
| `material.read` | Material sehen |
| `packlist.read` | Packliste dieses Projekts sehen |
| `power.read` | Stromplan dieses Projekts sehen |
| `dmx.read` | DMX-Plan dieses Projekts sehen |
| `file.input` | Eine Datei lesen, die du jedes Mal selbst auswählst |
| `material.propose` | Änderungen am Material vorschlagen |
| `packlist.propose` | Änderungen an der Packliste vorschlagen |
| `file.output` | Eine Datei erzeugen, die du selbst speicherst |

Regeln dazu:

- **Nie mehr als die Person selbst darf.** Die App legt nur Daten vor, die diese Person sehen darf. Beim Übernehmen prüft der Server ihre Rechte erneut.
- **Immer nur ein Projekt.** Ein Plugin läuft für das geöffnete Projekt.
- **Nie verfügbar,** auch nicht als Berechtigung: Schlüssel, Token, Passwörter, Nutzer und Rechte, Freigabelinks, Abgleich, Verlauf und andere Plugins.
- **Zustimmung bei der Installation.** Verlangt ein Update mehr, fragt die App erneut. Bis dahin bleibt die alte Version aktiv.
- **Unbekannte Berechtigungen** führen zur Ablehnung des Pakets.

### Ein Durchlauf

1. Die Person startet das Plugin im Projekt. Von selbst startet keines.
2. Die App erstellt die Kopie der erlaubten Daten und übergibt sie.
3. Das Plugin rechnet innerhalb fester Grenzen und liefert genau ein Ergebnis.
4. Die App prüft das Ergebnis. Bei Fehler, Zeitüberschreitung oder falschem Format wird alles verworfen und der Grund angezeigt.
5. Vorschläge erscheinen als Liste mit altem und neuem Wert. Löschungen stehen oben und sind einzeln zu bestätigen.
6. „Übernehmen“ speichert die ausgewählten Änderungen im Namen der Person, mit Plugin und Version im Verlauf. Hat sich ein Wert inzwischen geändert, wird er neu angezeigt statt überschrieben. Danach gelten die normalen Konfliktregeln.

Berichte bestehen nur aus Überschriften, Text und Tabellen. Die App stellt sie selbst dar, ohne HTML, Skripte oder Links. Erzeugte Dateien haben eine beim Hochladen festgelegte Endung aus einer kurzen erlaubten Liste, etwa `.csv`, `.txt` oder `.json`, und werden nie automatisch geöffnet.

## 5. Paketformat

Ein Plugin ist eine Datei mit der Endung `.epplugin`. Sie besteht aus einem kurzen Kopf mit der Unterschrift des Autors und einem unveränderten ZIP-Archiv:

| Datei im Archiv | Inhalt |
| --- | --- |
| `plugin.toml` | Angaben zum Plugin |
| `plugin.wasm` | das Programm |
| `README.md` | Beschreibung für Nutzer, als reiner Text angezeigt |
| `LICENSE` | Lizenz |

```toml
format = 1
id = "beispiel.ersatzkabel"
name = "Ersatzkabel ergänzen"
version = "1.2.0"
api = 1
description = "Schlägt für je zehn Scheinwerfer ein Ersatzkabel vor."
source = "https://example.org/ersatzkabel"
permissions = ["packlist.read", "packlist.propose"]
```

- `id` ist auf einem Server eindeutig und bleibt an den Schlüssel des ersten Autors gebunden.
- Eine veröffentlichte Version ändert sich nie. Jede Korrektur bekommt eine neue Nummer.
- `api` nennt die Fassung der Schnittstelle. Kennt die App sie nicht, installiert sie das Plugin nicht und sagt warum.
- Unbekannte Dateien, doppelte Namen, Pfade wie `../`, Verknüpfungen und zu große Archive werden abgelehnt.

**Startwerte für Grenzen,** geschätzt und in Folgeaufgabe C (#91) zu messen: Paket 5 MiB, entpackt 20 MiB, Arbeitsspeicher 64 MiB, Ergebnis 5 MiB, Laufzeit 10 Sekunden, dazu eine Grenze für Rechenschritte.

## 6. Unterschriften

Es gibt zwei, weil sie zwei verschiedene Fragen beantworten. Verwendet wird Ed25519.

| Unterschrift | Frage | Schlüssel |
| --- | --- | --- |
| **Autor** | Kommt das Update von derselben Person wie die erste Version? | Entsteht auf dem Gerät des Autors und bleibt dort. |
| **Freigabe** | Hat ein Admin dieses Servers genau diese Datei freigegeben? | Freigabeschlüssel auf dem Gerät eines Admins, nicht auf dem Server |

- Die Autorenunterschrift gilt für das ganze Archiv und wird vor dem Entpacken geprüft.
- Die Freigabe nennt Server-Kennung, `id`, Version, Prüfsumme, Berechtigungen und Zeitpunkt. So lässt sie sich nicht auf ein anderes Paket oder einen anderen Server übertragen.
- Geräte merken sich den öffentlichen Freigabeschlüssel beim ersten Verbinden. Ein neuer Schlüssel muss vom bisherigen unterschrieben sein. Ist der bisherige verloren, muss jede Person den neuen ausdrücklich bestätigen.
- Die App prüft beide Unterschriften beim Installieren und die Prüfsumme bei jedem Start.
- Eine ältere Version als die installierte lehnt die App ab, außer die Person wählt sie bewusst und sie ist nicht gesperrt.

**Was das nicht leistet:** Eine Unterschrift sagt, woher ein Plugin kommt, nicht dass es harmlos ist. War der Server schon beim ersten Verbinden übernommen, merkt sich das Gerät einen falschen Schlüssel. Und weil der Server die Website selbst ausliefert, schützt die Freigabe dort nicht vor einem übernommenen Server, sondern nur in der Desktop-App.

## 7. Hochladen, prüfen, zurückziehen

```text
hochgeladen → automatisch geprüft → wartet auf Freigabe → freigegeben → zurückgezogen
                     ↓                      ↓                     ↓            ↓
                 abgelehnt              abgelehnt              gesperrt ← ← ← ←
```

**Hochladen.** Nötig ist ein eigenes Recht „Plugins hochladen“. Ohne Verbindung ist Hochladen nicht möglich, die App sagt das.

**Automatische Prüfung** auf dem Server, ohne das Plugin auszuführen: Archiv, Größen, Angaben, Unterschrift, Versionsnummer, gültiges WebAssembly und keine verlangten Funktionen von außen.

**Freigabe** durch einen Admin. Er sieht Autor, Beschreibung, Quelltext-Link, Berechtigungen und bei Updates jede Änderung daran. Die Seite empfiehlt einen Probelauf mit Beispieldaten. Die App behauptet nie, ein Plugin sei „sicher“, sondern nur „freigegeben von …“. Freigeben dürfen nur Admins (P3). Fehlt der Quelltext, weist die Seite darauf hin (P7).

**Installieren.** Jede Person installiert für sich selbst. Installierte Plugins laufen ohne Internet und ohne Server. Eine App ganz ohne Server kann eine Datei direkt öffnen. Dann gibt es keine Freigabe, und die App warnt deutlich. Mit Server lässt sich nichts ohne Freigabe installieren (P4).

**Zurückziehen und sperren.**

| | Zurückgezogen | Gesperrt |
| --- | --- | --- |
| Wer | Autor oder Admin | nur Admin |
| Wofür | veraltet, wird nicht mehr gepflegt | schädlich oder gefährlich fehlerhaft |
| Neue Installation | nein | nein |
| Bereits installiert | läuft weiter, mit Hinweis | startet nicht mehr, ein laufendes wird beendet |

- Gesperrt wird eine Version, ein ganzes Plugin oder alles von einem Autorenschlüssel. Mit Grund, den Nutzer sehen.
- Sperren geht im Notfall von jedem Gerät aus, auch ohne Freigabeschlüssel. Nur das Aufheben muss damit unterschrieben sein. Ein übernommener Server könnte so höchstens Plugins abschalten, aber keine gesperrten zurückbringen.
- Die Sperrliste hat eine steigende Nummer. Eine ältere Liste nimmt kein Gerät an. Das verhindert den [Rückfall auf einen alten Stand](https://theupdateframework.io/security/). Ein übernommener Server könnte neue Sperren aber verschweigen.
- Geräte holen sie bei jedem Abgleich. Ohne Verbindung kann eine Sperre nicht ankommen. Die App zeigt dann, wie alt ihre Liste ist. Ab 14 Tagen warnt sie deutlich, das Plugin läuft aber weiter (P5).
- Beim Sperren sieht der Admin, welche übernommenen Änderungen von diesem Plugin stammen. Sie werden nicht automatisch rückgängig gemacht, damit keine spätere Arbeit verloren geht.

**Temporärer Server.** Er gibt freigegebene Plugins und die Sperrliste unverändert weiter. Der lokale Admin kann dort Plugins für die laufende Sitzung abschalten, aber keine neuen freigeben.

## 8. Was ein bösartiges Plugin höchstens anrichten kann

Angenommen, ein schädliches Plugin wurde freigegeben, installiert und gestartet.

### Solange die Abschottung hält

| Versuch | Höchstens möglich | Grenze |
| --- | --- | --- |
| Daten zerstören | Falsche oder löschende Vorschläge machen | Nichts ändert sich ohne „Übernehmen“. Übernommenes bleibt im Verlauf nachvollziehbar. |
| Täuschen | Einen falschen Bericht zeigen, etwa „Alles in Ordnung“ | Die App kennzeichnet ihn als Ergebnis des Plugins. **Verhindern lässt sich das nicht.** |
| Daten stehlen | Vorgelegte Daten in Bericht, Vorschlag oder Datei verstecken | Kein Netz. Nach außen gelangen sie nur, wenn eine Person das Ergebnis übernimmt oder weitergibt. **Ganz ausschließen lässt sich das nicht.** |
| Schädliche Datei erzeugen | Zum Beispiel Formeln in einer CSV-Datei, die ein Tabellenprogramm ausführt | Kurze Liste erlaubter Endungen, kein automatisches Öffnen, Warnung beim Speichern |
| Gerät lahmlegen | Bis zur Laufzeitgrenze einen Prozessorkern und den erlaubten Speicher belegen | Abbruch durch die App, die Oberfläche bleibt bedienbar |
| Schlüssel oder Abgleich erreichen | Nichts | Sie werden nie übergeben, und es gibt keine Funktion dafür. |
| Jemanden zum Admin machen | Nichts | Rechte sind kein möglicher Vorschlag, und der Server lehnt es zusätzlich ab. |
| Andere Projekte lesen | Nichts, außer Material, das projektübergreifend ist und vorgelegt wurde | Nur Daten des geöffneten Projekts werden vorgelegt. |

**Der schlimmste realistische Fall** ist also, dass jemand falsche Vorschläge ungeprüft übernimmt oder einem falschen Bericht glaubt. Gerade bei Strom und Lasten kann das gefährlich sein. Deshalb darf ein Plugin den Stromplan lesen, aber nicht ändern, und keine eingebaute Warnung ausblenden.

### Wenn die Abschottung versagt

| Durchbrochen | Folge |
| --- | --- |
| nur `wasmi` | Das Plugin beherrscht den Worker. Es sieht weiter nur die vorgelegten Daten und kann ein beliebiges Ergebnis liefern. |
| zusätzlich das WebAssembly des Browsers | Code läuft im Prozess der Web-Ansicht. Je nach Browser und System sind Daten der App, die dort liegen, erreichbar, auch eine laufende Anmeldung. |
| zusätzlich die Abschottung von Browser oder System | Alles, was die angemeldete Person am Gerät darf. |

Dafür müssten mehrere voneinander unabhängige Fehler zusammenkommen. Unmöglich ist es nicht. Der Schaden auf dem Server bliebe auf die Rechte der betroffenen Person begrenzt, bei einem Admin also entsprechend groß. Gegenmaßnahmen sind schnelle Updates von `wasmi`, die Sperrliste und ein Schalter, mit dem ein Admin alle Plugins auf einmal abschaltet.

Diese Aussagen sind Entwurfsziele, keine Beweise. Die Folgeaufgaben müssen sie mit absichtlich bösartigen Testplugins prüfen.

## 9. Verworfene Alternativen

| Alternative | Vorteil | Warum nicht zuerst |
| --- | --- | --- |
| **Direkter Zugriff über Funktionen,** Plugins lesen und schreiben selbst | Mächtigere Plugins | Jede Funktion ist Angriffsfläche, und Änderungen kämen ohne Blick darauf in die Daten. |
| **Volles Vertrauen** wie bei Obsidian, wo Plugins [den Zugriff der App erben](https://obsidian.md/help/plugin-security) | Einfach zu bauen, alles möglich | Widerspricht der Vorgabe, dass Plugins keinen Zugriff auf Schlüssel und Abgleich bekommen. |
| **Fähigkeiten einzeln freischalten** wie bei [Zed](https://zed.dev/docs/extensions/capabilities.html), zum Beispiel Netzzugriff nur zu einer Adresse | Anbindung fremder Dienste | Mit Netz kann ein Plugin Daten stehlen. Lässt sich später ergänzen. |
| **Keine Programme, nur Regeln und Vorlagen** | Kaum Risiko | Reicht für Hausregeln und Berichte, aber nicht für das Einlesen fremder Formate. |
| **Ein weltweiter Share** für alle Server | Größere Auswahl | Jemand müsste ihn dauerhaft betreiben, prüfen und haften. Dateien lassen sich auch so austauschen. |

## 10. Getroffene Entscheidungen

Der Projektinhaber hat am 21.12.2026 alle Vorschläge übernommen (#58).

- **P1:** In der ersten Version liefern Plugins nur Berichte, Dateien und Änderungsvorschläge. Geändert wird erst, wenn eine Person „Übernehmen“ wählt.
- **P2:** Jeder Server bekommt seinen eigenen Plugin-Share.
- **P3:** Nur Admins geben Plugins frei. Das Hochladen ist ein einzeln vergebbares Recht.
- **P4:** Ohne Freigabe lässt sich ein Plugin nur in einer App ohne Server installieren, mit deutlicher Warnung.
- **P5:** Plugins stoppen nicht, wenn die Sperrliste lange nicht aktualisiert wurde. Ab 14 Tagen warnt die App deutlich. Sonst fiele ein Plugin mitten in einer Veranstaltung ohne Internet aus.
- **P6:** Für die zusätzliche Schutzschicht dürfen Plugins deutlich langsamer laufen, im Versuch etwa neunmal.
- **P7:** Der Quelltext muss nicht offen sein. Fehlt er, sieht der Admin das vor der Freigabe.

Soll P1 später gelockert werden, müssen die Abschnitte 3, 4 und 8 neu bewertet werden.

## 11. Folgeaufgaben

Jede Aufgabe hat ein eigenes Issue. Dort stehen Umfang und alle prüfbaren Punkte.

| | Issue | Aufgabe | Fertig, wenn | Braucht |
| --- | --- | --- | --- | --- |
| **A** | #88 | Datenformat für Eingaben, Berichte und Vorschläge festlegen | Format ist beschrieben und mit Version versehen. Ungültige und zu große Ergebnisse werden in Tests abgelehnt. Rechte, Nutzer und Schlüssel sind darin nicht darstellbar. | #5 |
| **B** | #89 | Pakete lesen und Unterschriften prüfen, ohne Netz, Uhr und Dateizugriff | Tests für veränderte Pakete, falsche Schlüssel, `../`, übergroße Archive, unbekannte Berechtigungen und ältere Versionen | #1 |
| **C** | #91 | Ausführung mit `wasmi` in der abgeschotteten Umgebung bauen | Bösartige Testplugins (Endlosschleife, Speicher, verlangte Funktionen, Riesenergebnis) werden gestoppt. Netz- und Speicherzugriff aus dem `iframe` scheitern nachweislich in Chrome, Firefox, Safari und der Desktop-App auf allen drei Systemen. Grenzen sind gemessen. | A, #21, #22 |
| **D** | #90 | Regeln für Zustände, Freigabe und Sperrliste bauen | Tests für alle Übergänge. Gesperrtes startet nie, alte Listen werden abgelehnt, Aufheben geht nur mit Unterschrift. Nur wer es darf, kann freigeben. | #6 |
| **E** | #92 | Freigabeschlüssel erzeugen, sichern und wechseln | Privater Schlüssel verlässt das Gerät des Admins nur in einer verschlüsselten Sicherung. Tests für Wechsel und Verlust. | B, D, #22 |
| **F** | #93 | Share auf dem Server bauen: hochladen, prüfen, suchen, herunterladen, sperren | Schlechte Pakete werden abgelehnt, ohne sie auszuführen. Sperren kommen beim nächsten Abgleich an. | B, D, #15, #19 |
| **G** | #95 | Oberfläche zum Suchen, Installieren, Freigeben und Sperren bauen | Berechtigungen stehen in einfachen Worten vor der Installation. Ohne Verbindung erklärt die App, was nicht geht. | C, E, F, #21 |
| **H** | #94 | Vorschau und Übernehmen von Vorschlägen bauen | Ohne Bestätigung ändert sich nichts. Zwischenzeitlich geänderte Werte werden nicht überschrieben. Plugin und Version stehen im Verlauf. | A, C, #21 |
| **I** | #96 | Vorlage, Anleitung und zwei Beispielplugins schreiben | Eine Person ohne Vorwissen baut damit ein Plugin. Die Beispiele laufen in der automatischen Prüfung. | A, B, C |
| **J** | #97 | Weitergabe über den temporären Server ergänzen | Plugins und Sperrliste kommen unverändert an. Der lokale Admin kann abschalten, aber nicht freigeben. | F, #30 |

**Reihenfolge:** Zuerst A, B und D. Danach C und E, dann F und H, zuletzt G, I und J. C zeigt, ob die vorgeschlagene Abschottung überall funktioniert, und sollte vor der Arbeit an F, G und H fertig sein.
