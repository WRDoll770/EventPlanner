# Anforderungen

Diese Vorgaben kommen vom Projektinhaber. Änderungen daran bitte zuerst in einem Issue besprechen.

## 1. Server und Apps

- Ein Server auf Docker-Basis, dazu eine Website und Apps für Mac, Windows und Linux. Alles in Rust.
- Es gibt bis zu zwei Hauptserver. Alle nutzen Server 1. Fällt er aus, übernimmt Server 2 von selbst. Ist Server 1 zurück, gleichen sich beide ab, und alle nutzen wieder Server 1.
- Ein neuer Server lässt sich beim Einrichten als zweiter verwenden: Einmalcode und Adresse von Server 1 eingeben, dort bestätigt ein Admin. Danach tauschen beide ihre Schlüssel aus und sprechen nur über HTTPS.
- Die Website läuft auf beiden Hauptservern. Solange Server 1 erreichbar ist, leitet Server 2 alles an ihn weiter.
- Welcher Server der erste und welcher der zweite ist, stellen nur Admins ein, und zwar auf der Website. Die Apps kennen beide Adressen.
- Jede App funktioniert auch allein ohne Server.
- Über den Server laufen Abgleich und Backups.
- Anmeldung über OIDC (zum Beispiel Keycloak) oder mit lokalem Konto.
- OIDC richtet der lokale Admin auf der Website ein. Die Angaben werden direkt auf dem Server gespeichert. Die Anmeldung mit lokalem Konto bleibt immer möglich.
- Über Keycloak darf sich nur anmelden, wer dort eine bestimmte Rolle hat, die Zugangsrolle. Der lokale Admin legt fest, wie sie heißt. Die Adminrolle genügt auch. Wer die Rolle verliert, verliert den Zugang.
- Zugangs- und Adminrolle prüft der Server bei jeder Anmeldung und jedes Mal, wenn jemand die App oder die Website öffnet, dazu etwa stündlich. So wird man auch nachträglich Admin, ohne sich neu anzumelden.
- Die Apps prüfen, ob es Updates gibt. Ein Klick auf „Update“ lädt die neueste Version und installiert sie. Quelle ist der Server, mit dem die App verbunden ist.

## 2. Projekte

- Ein Projekt hat eine Location, eine Dauer und optional ein 3D-Modell.
- Der Modell-Viewer des Projektinhabers ist in die Website eingebaut (`crates/ep-web/model-viewer`), bitte keinen neuen bauen.
- Auf der Website lässt er sich auch am Handy und am iPad steuern.
- 3D-Modelle gibt der Server nur an Angemeldete heraus.
- Eine Checkliste zeigt alles, was noch offen ist.
- Projekte lassen sich direkt als Kalender exportieren.
- Der Server ist zugleich ein CalDAV-Server. Kalender-Apps zeigen darüber die Projekte mit ihrer Dauer als Termine. Ändern lassen sie sich nur im Event Planner.

## 3. Dateien und Freigaben

- Dateien wie PDFs und Showfiles liegen im Projekt in frei anlegbaren Ordnern, zum Beispiel Licht, Ton und Video.
- Freigeben lassen sich einzelne Dateien und ganze Ordner. Eine Ordnerfreigabe gilt auch für den Inhalt.
- Freigaben nach außen gehen mit oder ohne Passwort oder mit Anmeldung.

**Tempshare:** Dateien beliebiger Größe kurz per QR-Code weitergeben, vor allem im lokalen Netz.

- Die Datei bleibt nur auf dem Originalgerät und wird erst beim Abruf durchgereicht. Muss sie doch woanders zwischengespeichert werden, wird sie dort nach einer einstellbaren Zeit gelöscht.
- Es gibt zwei QR-Codes. Der lokale zeigt auf das Gerät im Netz, über das die Website läuft. Der zweite geht online über den Server, für alle, die nicht im selben Netz sind.

## 4. Strom

- Pro Gerätetyp ist die Leistung in Watt festgelegt, eingetragen von Hand oder aus einem Import.
- Man gibt die Zuleitungen an, zum Beispiel 1x 63 A und 1x 16 A, optional mit Sicherung.
- Ein Rechner schlägt vor, welches Gerät auf welcher Zuleitung liegt.
- Ton und Licht sollen getrennten Strom haben. Der Vorschlag trennt sie, wo es geht. Liegt doch beides zusammen, gibt es eine Meldung, aber keine Sperre.
- Video und Licht dürfen ohne Meldung an einem Stromkreis liegen. Der Vorschlag trennt sie trotzdem, wo es geht.

## 5. DMX

- Man gibt die Nodes an und platziert sie direkt in 2D oder 3D.
- Geräte und DMX-Kanäle kommen aus MVR- oder GDTF-Dateien, aus GrandMA3-Showfiles (sofern möglich) oder von Hand.
- Aus der MVR-Datei entsteht automatisch eine 2D- und 3D-Ansicht, in der man Kabel zieht.
- Die App schlägt vor, welche Geräte hintereinander hängen sollten. Alles bleibt von Hand änderbar.
- 24 Geräte je DMX-Linie sind ein Richtwert. Mehr ist möglich, dann erscheint eine Warnung.

## 6. Material und Packliste

- Material hat Titel, Beschreibung, Standort und Besonderheiten.
- Man sieht, ob es im Zeitraum schon für ein anderes Projekt eingeplant ist.
- Pro Projekt gibt es eine Packliste.
- Einfache Bedienung ist hier besonders wichtig.

## 7. Gemeinsame Bereiche

- Ein eigener, globaler GDTF-Share zum Hochladen von `.gdtf`-Dateien
- Ein Plugin-Share zum Hoch- und Herunterladen von Plugins für Lichtpulte, zum Beispiel Lua-Plugins für die grandMA3. Der Event Planner führt sie nicht aus. Jedes Plugin hat eine eigene Seite mit Beschreibung, Bildern und allen Versionen zum Herunterladen.
- Ein Wiki in der App

**Chat:** Leute mit einem Konto und den Rechten dafür schreiben sich direkt im Event Planner.

- Jedes Projekt hat einen Chat. Dazu gibt es Direktnachrichten zwischen zwei Personen, die für alle Projekte gelten.
- Direktnachrichten bekommen nur die beiden, auch Admins nicht.
- Verschicken lassen sich Text, Bilder, Sprachnachrichten und Dateien.
- Text lässt sich formatieren: fett, kursiv, Listen, Zitate, Links und Code. Emojis sind auswählbar.
- Der Chat funktioniert auch im lokalen Netz ohne Internet. Ohne Verbindung Geschriebenes wird später gesendet.
- App und Website benachrichtigen über neue Nachrichten. Jeder Chat lässt sich stummschalten.
- Auf Wunsch benachrichtigt die Website auch, wenn sie geschlossen ist. Der Dienst des Browsers dafür erfährt weder Text noch Namen.

## 8. Nutzer und Rechte

- **Nur Admins** vergeben und entziehen Rechte für den ganzen Server. Jedes Recht lässt sich einzeln an- und ausschalten.
- **Projekt-Owner** vergeben und entziehen Rechte zum Lesen und Schreiben in ihrem Projekt, auch ohne Admin zu sein. Admins können das in jedem Projekt.
- **Allgemeine Rechte gelten auch in jedem Projekt.** Dort kommen Rechte dazu. Weg fällt nur, was dort ausdrücklich verboten ist.
- In einem Projekt lassen sich **Rollen** anlegen, die Rechte bündeln. Eine Person bekommt eine Rolle, auf Wunsch mit zusätzlichen oder ohne einzelne Rechte daraus, oder nur einzelne Rechte.
- **Lesen und Schreiben sind in jedem Bereich getrennt:** Projekte, Dateien, Material, Wiki, Projekt-Chat und Direktnachrichten. Keins schließt das andere ein. Wer nur schreiben darf, sieht dort nichts, auch nicht die eigenen Einträge.
- Dateien herunterzuladen ist ein eigenes Recht. Lesen heißt nur, sie in der App anzusehen.
- In der Liste der Personen stehen gesperrte ganz unten.
- Admins können Personen löschen, nur nicht sich selbst und nicht den lokalen Admin. Die Person verliert sofort jeden Zugang. Ihre Einträge und ihr Name im Verlauf bleiben.
- Beim Anlegen einer Person und beim Zurücksetzen kann ein Passwort temporär sein. Dann muss die Person bei der nächsten Anmeldung ein eigenes setzen.
- Auch ein Admin kann niemanden zum Admin machen. Admin wird man nur über eine Keycloak-Rolle oder als der eine lokale Admin, der bei der Einrichtung entsteht.

## 9. Offline und Konflikte

- Ohne Verbindung speichern App und Website zwischen und gleichen sofort ab, sobald sie wieder online sind.
- Haben zwei Nutzer verschiedene Stände, gilt der neueste.
- Ist ein Admin beteiligt, wird er gefragt: „keep mine“, „keep specific“ oder „keep user“.
- Entscheiden dürfen nur Admins und Personen mit dem eigenen Recht dafür. Schreibrecht an einer Datei reicht nicht.
- Personen mit diesem Recht entscheiden nur über Dateien, die sie sehen dürfen, Admins über alle. Jede Datei wird einzeln entschieden, auch von verschiedenen Personen.
- Dürfen mehrere Personen entscheiden, gilt die erste Entscheidung.
- Wurden in zwei Ständen verschiedene Dateien geändert, hinzugefügt oder gelöscht, wird beides übernommen. Nur bei derselben Datei gilt die neueste Fassung, oder es wird gefragt.
- Wer gefragt wird, sieht beide Fassungen einer Datei:
  - Textdateien wie XML und JSON nebeneinander mit markierten Unterschieden, wie bei Git
  - Fotos und andere anzeigbare Dateien nebeneinander
  - Audio und Video zum Abspielen nebeneinander
  - ZIP-Dateien vorübergehend entpackt, mit Blick auf die Dateien darin
  - alle anderen mit Name, Zeitpunkt, Größe und Person
- Gewählt wird eine Fassung, oder man behält beide. Die zweite wird dann eine eigene Datei.
- Wird eine Datei gelöscht, die jemand anderes gleichzeitig geändert hat, bleibt sie wie in einem Papierkorb wiederherstellbar. Wer sie geändert hat, wird benachrichtigt.
- Jede Fassung lässt sich herunterladen und am eigenen Rechner prüfen.
- Der Vergleich lässt sich schließen, ohne zu entscheiden. Dann ändert sich nichts, und die Frage bleibt offen.

## 10. Temporärer Server im lokalen Netz

- Ist kein Hauptserver erreichbar, kann ein festgelegter PC zum temporären Server werden. Er liefert dann auch die Website aus.
- Wer die App auf diesem PC bedient, ist dort der lokale Admin. Er braucht dafür kein eigenes Passwort und bekommt keine zusätzlichen Rechte in Projekten.
- Andere Geräte finden den temporären Server automatisch, ohne eine Adresse einzutippen.
- Zusätzlich zur Adresse wird eine feste Kennung gespeichert. Ändert sich die Adresse per DHCP, übernehmen die Geräte die neue anhand dieser Kennung.
- Beide Seiten prüfen sich gegenseitig per Token.
- Der lokale Admin nimmt Anfragen an oder lehnt sie ab und kann alle auf einmal rauswerfen. Das geht nur an diesem PC.
- Erreicht nur ein anderes Gerät einen Hauptserver, arbeiten trotzdem alle über den temporären Server. Er schickt die Daten über das verbundene Gerät.
- Hat der festgelegte PC selbst Internet, erreichen Geräte ohne Internet im selben Netz den Hauptserver über ihn, auch mit Dateien. Für Browser trägt man am Gerät einmal eine Adresse des PCs im WLAN ein.

## 11. Qualität

- Moderne Oberfläche, in der man sich schnell zurechtfindet.
- Tests decken so viel wie möglich ab. Wo es geht, wird die Korrektheit mathematisch bewiesen.
- Sinnvolle zusätzliche Funktionen sind willkommen, bitte zuerst als Issue vorschlagen.
