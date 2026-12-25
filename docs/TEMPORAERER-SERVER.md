# Temporärer Server

> **Stand:** Der festgelegte PC springt von selbst ein, und die anderen Desktop-Apps finden ihn (#305). Admins legen ihn auf der Seite „Temporärer Server“ fest, und am PC lässt man dort die Geräte herein (#317). Browser im selben Netz können mitlesen (#332). Ändern dürfen sie dort nichts (#331). Desktop-Apps teilen über ihn auch Dateien kurz (#192) und laden, ergänzen und ändern über ihn die Dateien der Projekte (#481) und hängen Dateien an Nachrichten in deren Chat (#482). Auch Neues in der GDTF-Ablage und bei Plugins geht über ihn (#530). Hat nur ein Gerät Internet, erreichen die anderen darüber den Hauptserver (#31). Ist es der festgelegte PC, geht alles über ihn, auch Dateien. Ist es ein anderes, gehen kurz geteilte Dateien darüber, wenn die Person dort zustimmt (#195). Fehlt der PC, hilft jede andere Desktop-App mit Internet beim Abgleich (#397). Browser erreichen den Hauptserver über den festgelegten PC, wenn das Gerät einmal dafür eingestellt ist (#399).

Ist kein Hauptserver erreichbar, auch nicht Server 2, übernimmt nach 30 Sekunden ein festgelegter PC im lokalen Netz (E2). Dann ist niemand da, der Konten und Rechte kennt. Deshalb verteilt der Hauptserver vorher Ausweise, mit denen sich Gerät und PC gegenseitig prüfen.

## Ausweis

Jede angemeldete Desktop-App holt sich einen. Der Hauptserver unterschreibt ihn. Springt gerade Server 2 ein, tut er es. Geräte und PC nehmen Ausweise von jedem Hauptserver aus der geltenden Serverliste an. Darin stehen:

- der öffentliche Schlüssel des Geräts, Konto, Name und Rechte, auch die in jedem bereitgestellten Projekt
- wann er ausgestellt wurde und bis wann er gilt, nämlich 14 Tage (E3)
- der PC, der einspringen darf, mit seinem Schlüssel und seinen Projekten

| Wer prüft | Womit | Was |
| --- | --- | --- |
| Der PC | Ausweis, den das Gerät vorzeigt | Unterschrift eines Hauptservers, Ablauf, Schlüssel des Geräts |
| Das Gerät | eigener Ausweis | Ablauf, und ob der Schlüssel des PCs darin steht |

Ein fremder PC hat den geheimen Schlüssel nicht. Dass er dieselbe Kennung oder Adresse nennt, nützt ihm nichts. Die Regeln stehen in `ep-core`, `device_pass.rs`, die Unterschriften in `ep-sync`, `device_pass.rs`.

Die App fragt beim Verbinden und danach alle 30 Sekunden mit `POST /api/device-pass` nach. Sie speichert den neuen Ausweis, wenn sich etwas geändert hat oder der alte mindestens eine Stunde alt ist. Mit der Anfrage beweist sie, dass ihr der Schlüssel gehört. Browser bekommen keinen Ausweis.

Im Ausweis steckt eine **Karte**. Sie enthält nur den Schlüssel des Geräts und den Ablauf und ist einzeln unterschrieben. Damit zeigt ein Gerät einem unbekannten anderen, dass es zum selben Hauptserver gehört, ohne Namen, Konto oder Rechte zu verraten. Gebraucht wird sie, [wenn der PC fehlt](#wenn-der-pc-fehlt).

Unterschrieben ist der Text des Ausweises, so wie er übertragen wird. Neue Angaben brauchen deshalb keine neue Version: Ein älteres Programm prüft die Unterschrift und übergeht, was es nicht kennt.

## PC festlegen

1. Auf dem PC die Desktop-App öffnen und mit dem Hauptserver anmelden.
2. Als Admin unter „Personen“ die Seite „Temporärer Server“ öffnen, auf der Website oder in der App.
3. Den PC und die Projekte auswählen und speichern. Neue Projekte kommen nicht von selbst dazu.

Dahinter stehen diese Anfragen, alle nur für Admins:

| Anfrage | Angaben | Wirkung |
| --- | --- | --- |
| `GET /api/temp-server` | | zeigt alle Desktop-Apps, die sich schon gemeldet haben, und den festgelegten PC |
| `PUT /api/temp-server` | `device`, `projects` | legt PC und Projekte fest und ersetzt, was vorher galt |
| `DELETE /api/temp-server` | | danach springt kein PC mehr ein |

Auf dem PC muss die Desktop-App angemeldet sein. Endet die letzte Sitzung dieses Kontos, etwa durch eine Sperre, das Löschen oder 14 Tage ohne Verbindung, steht der PC nicht mehr in neuen Ausweisen. Nach der nächsten Anmeldung gilt er wieder. `is_signed_in` zeigt das an.

Server 2 bekommt die Auswahl mit. Die Liste der Apps bekommt er nicht, denn sie melden sich bei ihm selbst, sobald er Server 1 ist.

## Beitritt im lokalen Netz

Der PC meldet sich mit seiner Kennung im Netz, siehe [Bericht zur Suche](versuche/netzsuche.md). Unter dieser Adresse läuft der Beitritt so ab:

1. **Schlüssel:** Beide verbinden sich mit TLS 1.3 und beweisen dabei ihren Geräteschlüssel. Das Gerät nimmt nur den Schlüssel an, der in seinem Ausweis als PC steht. Einem fremden PC zeigt es seinen Ausweis nicht.
2. **Ausweis:** Das Gerät schickt seinen Ausweis. Der PC prüft Unterschrift, Ablauf und ob der Ausweis zum bewiesenen Schlüssel gehört. Passt etwas nicht, entsteht keine Anfrage.
3. **Anfrage:** Der lokale Admin sieht das Gerät mit dem Namen aus dem Ausweis. Das Gerät wartet und hört alle 10 Sekunden, dass es noch warten muss.
4. **Entscheidung:** Nach der Annahme gehört die Verbindung dem Abgleich. Vorher fließen keine Projektdaten.

| Der lokale Admin | Wirkung |
| --- | --- |
| nimmt an und merkt es sich | Das Gerät kommt herein, auch nach einem Abbruch und bei jedem weiteren Ausfall ohne neue Anfrage. So ist es voreingestellt. |
| nimmt nur für dieses Mal an | Das Gerät kommt herein, nach einem Abbruch auch ohne neue Anfrage. Springt der PC das nächste Mal ein oder startet die App dort neu, fragt es wieder an. |
| lehnt ab | Eine laufende Verbindung endet sofort. Die Person darf noch einmal anfragen. |
| sperrt | Eine laufende Verbindung endet sofort. Anfragen geht erst wieder nach dem Entsperren. |
| wirft alle raus | Alle laufenden Verbindungen und alle Tempshares enden sofort. Jedes Gerät muss neu anfragen, auch gemerkte. |

Läuft der Ausweis während der Verbindung ab, endet sie ebenfalls. Ein Gerät fragt nur neu an, wenn die Person das möchte (`ask`). Sonst käme nach jedem Ablehnen gleich die nächste Anfrage.

Die Annahme ersetzt keine Rechte. Was jemand sehen und ändern darf, steht im Ausweis und wird zusätzlich geprüft.

Die Nachrichten stehen in `ep-sync`, `join.rs`, die Verbindung in `ep-discovery`: `Host` für den PC, `join` für das Gerät und `JoinDesk` für den lokalen Admin.

## Abgleich über den PC

PC und Geräte arbeiten dabei mit demselben Speicher wie beim Abgleich mit dem Hauptserver. Der PC braucht keine eigene Datenbank.

1. Beide nennen die Nummer der letzten Bestätigung des Hauptservers, die sie kennen.
2. Wer mehr kennt, schickt der anderen Seite, was ihr fehlt. Der PC prüft dabei die Unterschrift des Hauptservers.
3. Das Gerät schickt die eigenen Änderungen aus seinem Postausgang, danach jede neue sofort.
4. Der PC prüft Unterschrift, Gerät, Konto, Recht und Projekt. Er speichert die Änderung dauerhaft und antwortet erst danach mit `saved`.
5. Der PC gibt alles an die anderen Geräte weiter, auch seine eigenen Änderungen. Aus einem Projekt, für das im Ausweis „Projekte lesen“ fehlt, bekommt ein Gerät nichts, darf aber mit „Projekte schreiben“ eigene Änderungen abgeben. Für den Chat eines Projekts gelten genauso „Projekt-Chat lesen“ und „Projekt-Chat schreiben“, für [Material und Wiki](#material-und-wiki) sowie [GDTF-Ablage und Plugins](#gdtf-ablage-und-plugins) deren eigene Rechte.

**Nichts davon ist endgültig.** Eigene Änderungen bleiben auf jedem Gerät im Postausgang, auch nach `saved` und auch, wenn der PC sie ablehnt. Ist der Hauptserver zurück, schickt sie ihm jedes Gerät selbst, und er entscheidet. Fällt der PC aus, geht deshalb nichts verloren. Was von anderen kommt, gilt als unbestätigt, bis der Hauptserver es bestätigt. Lehnt er es ab, [verschwindet es](ABGLEICH.md#ablehnungen) auf allen Geräten außer dem des Verfassers.

Das läuft über den PC: Änderungen in den Projekten, die ein Admin für ihn festgelegt hat, Nachrichten in deren Chat [mit ihren Dateien](#dateien-und-sprachnachrichten-im-chat), [Dateien im Projekt](#dateien-im-projekt-über-den-pc), [Material und Wiki](#material-und-wiki), [GDTF-Ablage und Plugins](#gdtf-ablage-und-plugins) sowie [verschlüsselte Direktnachrichten](#direktnachrichten-über-den-pc). Anderes bleibt auf dem Gerät, bis der Hauptserver zurück ist:

| Was | Warum |
| --- | --- |
| Freigaben von Dateien | Sie stehen nicht im Verlauf, und ändern kann sie nur der Hauptserver. |
| Direktnachrichten an Personen, für die ein Gerät keinen Schlüssel kennt | Siehe [Direktnachrichten über den PC](#direktnachrichten-über-den-pc). |
| Ältere Dateien aus Chat, GDTF-Ablage und Plugins | Der PC hält vor einem Ausfall nur [Dateien aus Projekten](#dateien-im-projekt-über-den-pc) bereit. |
| Entscheidungen zu Konflikten | Welche die erste war, weiß nur der Hauptserver. |

Was davon noch dazukommen soll, steht bei E1 in [ARCHITEKTUR.md](ARCHITEKTUR.md#getroffene-entscheidungen).

### Chat der Projekte

Direktnachrichten und Nachrichten aller Projekte stehen im Verlauf nebeneinander. Jedes Gerät sieht deshalb vor dem Abschicken in die Nachricht, wohin sie gehört, und der PC prüft es noch einmal.

- **Löschungen** nennen kein Projekt. Es zählt die Nachricht, die verschwindet. Kennt ein Gerät sie nicht, gibt es die Löschung nicht weiter, denn es könnte eine Direktnachricht sein. Das betrifft auch ältere Nachrichten, wenn die Person am PC diesen Chat nicht lesen darf: Ihre Löschung kommt dann erst über den Hauptserver an.
- **Regeln:** Wie beim Hauptserver lässt sich eine Nachricht nicht ändern, und löschen darf sie nur, wer sie geschrieben hat, oder ein Admin. Sonst antwortet der PC mit `not_allowed`.
- **Darf die Person am PC den Chat nicht lesen**, speichert ihr Gerät die Nachrichten trotzdem, um sie weiterzugeben. Die Oberfläche zeigt sie dort nicht. Ist der Hauptserver zurück, löscht das Gerät sie.
- **Ältere Apps** gleichen weiter ab, bekommen den Chat aber erst über den Hauptserver. Ob der PC ihn weitergibt, erkennt ein Gerät an Version 5 des Beitritts. Danach richten sich die Hinweise in der App.

Was der PC annimmt, entscheiden `TempServerPc::place_of` und `DevicePass::check_change` in `ep-core`.

#### Dateien und Sprachnachrichten im Chat

Sie gehen denselben Weg wie [neue Dateien im Projekt](#ohne-hauptserver-neues-und-änderungen):

1. Das Gerät bringt zuerst die Inhalte zum PC, in Teilen und mit Prüfsumme. Dafür braucht es in diesem Projekt „Projekt-Chat schreiben“. Bricht die Verbindung ab, geht es an derselben Stelle weiter.
2. Erst wenn der PC alle Inhalte einer Nachricht hat, bekommt er sie und gibt sie weiter.
3. Ein Gerät lädt einen Inhalt mit der Kennung der Nachricht. Der PC sieht in der Nachricht nach, ob er wirklich daran hängt, und im Ausweis, ob die Person den Chat dieses Projekts lesen darf. Außerdem muss, wer die Nachricht geschrieben hat, den Inhalt selbst zum PC gebracht haben. Eine Dateiliste braucht es dafür nicht. Ohne „Dateien herunterladen“ gibt er nur heraus, was der Event Planner selbst anzeigt, nach derselben Prüfung wie bei Dateien.
4. Ist der Hauptserver zurück, bekommt er vom Gerät des Verfassers erst die Inhalte und dann genau diese Nachricht.

- **Bis der Hauptserver geantwortet hat**, bleibt alles auch beim Verfasser. Lehnt er die Nachricht ab, steht sie mit dem Grund und ihren Dateien wieder im Chat, zum Verwerfen oder für einen neuen Versuch.
- **Der PC löscht seine Kopien**, sobald der Hauptserver über die Nachricht entschieden hat oder jemand sie gelöscht hat, spätestens nach 14 Tagen. Auf seiner Festplatte liegen sie [unverschlüsselt](#wie-die-dateien-auf-dem-pc-geschützt-sind), wie der Text der Nachricht.
- **Ist auf dem PC kein Platz mehr**, wartet die Nachricht auf dem Gerät, und die App sagt den Grund. Nachrichten ohne Dateien gehen weiter.
- **Löscht ein Admin** eine Nachricht, die der Hauptserver noch nicht kennt, wartet seine Löschung, bis die Nachricht dort angekommen ist.
- **Ältere Dateien** aus dem Chat, von vor dem Ausfall, hat der PC nicht.
- **Ältere Apps:** Nimmt der PC noch keine Dateien im Chat, warten Nachrichten damit auf den Hauptserver. Ein Gerät erkennt es an Version 10 des Beitritts.

### Material und Wiki

Beide gehören zu keinem Projekt. Deshalb gehen sie immer über den PC, egal welche Projekte ein Admin für ihn festgelegt hat. Zum Material zählen auch einzelne Geräte mit Seriennummer.

- **Rechte:** Der PC prüft „Material lesen“, „Material schreiben“, „Wiki lesen“ und „Wiki schreiben“ aus dem Ausweis. Sie gelten für den ganzen Server. Was in einzelnen Projekten eingestellt ist, zählt hier nicht.
- **Darf die Person am PC den Bereich nicht lesen**, speichert ihr Gerät Neues trotzdem, um es weiterzugeben. Ihre App bekommt es nicht zu sehen, auch nicht als Namen auf der Packliste, und Browser am PC ebenso wenig. Ist der Hauptserver zurück, löscht das Gerät es.
- **Ältere Apps** gleichen weiter ab, bekommen Material und Wiki aber erst über den Hauptserver. Ob der PC beides weitergibt, erkennt ein Gerät an Version 6 des Beitritts.

Was die App am PC verbirgt, steht in `ep-app`, `viewer.rs`.

### GDTF-Ablage und Plugins

Auch sie gehören zu keinem Projekt und gehen immer über den PC. Die Dateien nehmen denselben Weg wie [im Chat](#dateien-und-sprachnachrichten-im-chat):

1. Die App prüft eine GDTF-Datei, bevor sie sie annimmt. Eine ungültige kommt nicht bis zum PC.
2. Das Gerät bringt zuerst die Inhalte zum PC, in Teilen und mit Prüfsumme. Bei Plugins sind das die Dateien einer Version und die Bilder. Erst danach bekommt er den Eintrag und gibt ihn weiter.
3. Ein Gerät lädt einen Inhalt mit der Kennung der GDTF-Datei oder des Plugins. Der PC sieht nach, ob er wirklich dazugehört, und wer ihn eingetragen hat, muss ihn selbst gebracht haben.
4. Ist der Hauptserver zurück, bekommt er vom Gerät des Verfassers erst die Inhalte und dann den Eintrag. Er prüft wie immer selbst. Lehnt er etwas ab, etwa weil es keine GDTF-Datei ist oder die Versionsnummer schon vergeben ist, sieht der Verfasser den Grund, und auf den anderen Geräten verschwindet der Eintrag.

| Was | Nötiges Recht, das der PC im Ausweis prüft |
| --- | --- |
| Einträge und Bilder sehen | „GDTF-Ablage lesen“ oder „Plugins lesen“ |
| Hinzufügen, ändern, wiederherstellen | „GDTF-Ablage schreiben“ oder „Plugins schreiben“ |
| Löschen | „GDTF-Dateien löschen“ oder „Plugins löschen“ |
| GDTF-Dateien und Versionen herunterladen | zusätzlich zum Lesen „Dateien herunterladen“ |

- **Ohne „Dateien herunterladen“** gibt der PC nur Bilder von Plugins heraus, und nur, wenn der Inhalt wirklich als PNG, JPEG oder WebP beginnt.
- **Mehrere Dateien einer Version** packt die App selbst in ein ZIP-Archiv, wie sonst der Hauptserver.
- **Ändert jemand ein Plugin, das der Hauptserver noch nicht kennt**, wartet diese Änderung auf dem Gerät, bis das Plugin dort angekommen ist. Ebenso wartet das Löschen einer neuen Version.
- **Ältere Dateien und Bilder**, von vor dem Ausfall, hat der PC nicht. Die Einträge dazu sieht man trotzdem.
- **Darf die Person am PC einen der Bereiche nicht lesen**, gilt dasselbe wie bei Material und Wiki.
- **Ältere Apps** gleichen weiter ab. GDTF-Ablage und Plugins bleiben dort auf dem Gerät, bis der Hauptserver zurück ist. Ob der PC beides weitergibt, erkennt ein Gerät an Version 12 des Beitritts.

Zu welcher Datei ein Inhalt gehört, entscheidet `LibraryContent::find` in `ep-core`.

### Protokoll

Die Nachrichten zwischen den Geräten stehen in `ep-sync`, `lan.rs`, der Ablauf in `client/lan.rs`: `Lan::serve` für den PC, `Lan::follow` für das Gerät. Eine Nachricht ist höchstens 4 MiB groß. Beide Seiten melden sich alle 20 Sekunden, nach 50 Sekunden Stille gilt die Verbindung als tot.

## Direktnachrichten über den PC

Der PC gibt Direktnachrichten weiter, ohne sie lesen zu können. Deshalb verschlüsselt sie das Gerät des Verfassers für jedes Gerät, das sie bekommen soll, einzeln. Der PC bekommt nur verschlossene **Umschläge** und die Angabe, an wen sie gehen.

```
Gerät von Alex ── Umschlag für Kims Laptop ──┐
               ── Umschlag für Kims PC ──────┼── temporärer Server ── Kims Laptop, Kims PC, Alex' zweites Gerät
               ── Umschlag für Alex' zweites ┘
```

### Schlüssel und Schlüsselliste

Jede Desktop-App erzeugt neben ihrem Geräteschlüssel (Ed25519, nur zum Unterschreiben) ein eigenes Schlüsselpaar zum Verschlüsseln (X25519). Der geheime Teil verlässt das Gerät nie. Er liegt in derselben Datenbank wie der Geräteschlüssel und die Nachrichten selbst.

**Anmelden:** Die App schickt den öffentlichen Teil mit `POST /api/message-keys` an den Hauptserver, unterschrieben mit ihrem Geräteschlüssel. Die Unterschrift nennt Hauptserver, Konto und den neuen Schlüssel. So kann niemand für ein fremdes Gerät einen Schlüssel eintragen. Der Server merkt sich dazu die Sitzung, aus der die Anfrage kam.

**Verteilen:** Als Antwort bekommt die App die Schlüsselliste. Darin steht je Gerät das Konto und der Geräteschlüssel, bei Konten mit „Direktnachrichten lesen“ auch der Schlüssel zum Verschlüsseln, dazu, wann die Liste ausgestellt wurde und dass sie 14 Tage gilt. Der Hauptserver unterschreibt sie wie einen [Ausweis](#ausweis), aber mit eigenem Zweck. Die App fragt zusammen mit dem Ausweis nach, also beim Verbinden und danach alle 30 Sekunden. Sie nennt dabei die Prüfsumme ihrer Liste und bekommt nur dann eine neue, wenn sich etwas geändert hat oder ihre mindestens eine Stunde alt ist.

| Frage | Regel |
| --- | --- |
| Wer steht darin? | Geräte, deren Sitzung noch gilt und deren Konto „Direktnachrichten lesen“ oder „Direktnachrichten schreiben“ hat. Wer nur schreiben darf, steht ohne Schlüssel zum Verschlüsseln darin. So lassen sich seine Nachrichten prüfen, aber niemand schickt ihm welche. |
| Wie viele Geräte je Konto? | Höchstens 32, damit ein einzelnes Konto die Liste nicht für alle lang macht. Kommt ein weiteres dazu, fällt das am längsten nicht mehr gesehene heraus. Meldet es sich wieder, wird es neu eingetragen. Wann ein Gerät da war, merkt sich der Server auf etwa eine Stunde genau. Sind mehr als 32 gleichzeitig in Betrieb, kann es deshalb bis zu einer Stunde dauern, bis ein verdrängtes wieder in der Liste steht. Bis dahin laufen seine Direktnachrichten nur über den Hauptserver. |
| Wer bekommt sie? | Desktop-Apps von Konten mit „Direktnachrichten lesen“ oder „Direktnachrichten schreiben“ |
| Was verrät sie? | Wie viele Geräte mit Desktop-App jemand hat. Fehlt bei allen Geräten der Schlüssel zum Verschlüsseln, erkennt man, dass die Person keine Direktnachrichten lesen darf. Die Oberfläche zeigt beides nicht. Namen der Geräte stehen nicht darin. |

**Der PC kann keinen Schlüssel unterschieben.** Die Liste kommt nur vom Hauptserver, nie vom temporären Server. Kommt sie über einen [Umweg](#wenn-der-pc-selbst-internet-hat), geht die Verschlüsselung vom Gerät bis zum Hauptserver durch, und jede App prüft zusätzlich dessen Unterschrift. Nennt der PC im lokalen Netz einen Schlüssel, übergeht ihn die App.

**Server 2** bekommt die Schlüssel mit und verteilt Listen auch, während er einspringt. Neue Schlüssel nimmt er dann nicht an. Die App versucht es wieder, sobald Server 1 zurück ist.

### Senden

1. Die Nachricht steht wie immer sofort im eigenen Postausgang, unterschrieben mit dem Geräteschlüssel. Daran ändert sich nichts, auch der spätere Weg zum Hauptserver bleibt gleich.
2. Die App sucht in ihrer Liste alle Geräte des Empfängers und alle anderen Geräte des Verfassers, die einen Schlüssel zum Verschlüsseln haben.
3. Sie verschließt den ganzen unterschriebenen Eintrag für jedes dieser Geräte einzeln und schickt die Umschläge dem PC. Löschungen gehen genauso.
4. Der PC speichert die Umschläge und antwortet mit `saved`. Endgültig ist das wie im übrigen Abgleich nicht.

| Fehlt | Was geschieht |
| --- | --- |
| jeder Schlüssel des Empfängers, etwa weil die Person nur im Browser arbeitet oder „Direktnachrichten lesen“ nicht hat | Die Nachricht wartet auf den Hauptserver. An ihr steht: „Kommt erst über den Hauptserver an.“ Einen genaueren Grund nennt die App nicht, denn die Rechte anderer gehen niemanden etwas an. |
| der Schlüssel eines von mehreren Geräten | Die anderen Geräte bekommen sie gleich, dieses über den Hauptserver. |
| die ganze Liste, oder sie ist abgelaufen | wie in der ersten Zeile |

#### Dateien und Sprachnachrichten

Auch sie bekommt der PC nur verschlüsselt:

1. Die App denkt sich für jede Datei einen zufälligen Schlüssel aus und verschlüsselt sie damit einmal, in Stücken wie bei den [Dateien vom Hauptserver](#wie-die-dateien-auf-dem-pc-geschützt-sind). Hängt dieselbe Datei an einer zweiten Nachricht, bekommt sie dort einen anderen Schlüssel.
2. Sie bringt nur die verschlüsselte Fassung zum PC. Dafür braucht es „Direktnachrichten schreiben“. Bricht die Verbindung ab, geht es an derselben Stelle weiter.
3. Erst wenn der PC alle Dateien einer Nachricht hat, bekommt er ihre Umschläge. Darin stehen neben der Nachricht auch die Schlüssel zu ihren Dateien. Außen nennt die App dem PC, welche verschlüsselten Dateien dazugehören.
4. Das Gerät des Empfängers holt sie, wenn die Person sie ansehen, abspielen oder herunterladen will. Der PC gibt sie nur einem Gerät, für das er einen Umschlag zu dieser Nachricht bekommen hat. Jedes Stück prüft das Gerät beim Entschlüsseln. Hat jemand die Datei am PC verändert, zeigt es sie nicht.

- **Recht zum Herunterladen:** Der PC gibt Dateien aus Direktnachrichten nur an Personen mit „Dateien herunterladen“. Es zählt das allgemeine Recht, nicht das aus einem Projekt. Ohne dieses Recht zeigt der Hauptserver trotzdem Bilder, Videos und Tonaufnahmen. Der PC kann nicht hineinsehen, was er da herausgibt, darum warten in diesem Fall auch sie auf den Hauptserver.
- **Der PC löscht seine Kopien**, sobald der Hauptserver die Nachricht hat, spätestens nach 14 Tagen. Löscht jemand die Nachricht vorher, erfährt der PC davon nichts und behält die verschlüsselte Datei bis dahin.
- **Ist auf dem PC kein Platz mehr**, wartet die Nachricht auf dem Gerät, und die App sagt den Grund. Nachrichten ohne Dateien gehen weiter.
- **Dateien, die der Hauptserver schon hatte**, bevor er ausfiel, hat der PC nicht.

### Empfangen

Das Gerät öffnet den Umschlag und übernimmt den Eintrag nur, wenn alles davon stimmt:

- Er lässt sich mit dem eigenen Schlüssel öffnen, und die Angaben außen am Umschlag sind unverändert.
- Der Eintrag trägt die Unterschrift des Geräts, das außen als Absender steht, und dieses Gerät gehört laut eigener Liste zum Konto des Verfassers.
- Er ist eine gültige Direktnachricht zwischen dem Verfasser und der Person an diesem Gerät. Auf den anderen Geräten des Verfassers muss der Empfänger zur Angabe außen passen.
- Eine Löschung stammt vom Verfasser der Nachricht, und das Gerät kennt diese schon.

Alles andere verwirft es, ohne es anzuzeigen. Verloren geht dadurch nichts, denn der Verfasser hat die Nachricht noch im Postausgang. Einen Umschlag mit einer Änderung, die es schon kennt, übergeht das Gerät. Ein zweites Mal eingespielt bewirkt er also nichts, auch nicht nach einer Löschung.

Die Nachricht gilt als unbestätigt wie alles, was über den PC kommt. Lehnt der Hauptserver sie später ab, [verschwindet sie](ABGLEICH.md#ablehnungen). Weiter gibt das Gerät sie nie: Den Hauptserver erreicht sie nur vom Gerät des Verfassers und steht dort genau einmal.

### Was der PC tut

- **Rechte:** Er nimmt Umschläge nur von Geräten an, in deren Ausweis „Direktnachrichten schreiben“ steht, und gibt sie nur an Geräte mit „Direktnachrichten lesen“ heraus. Das gilt auch für die eigenen Geräte des Verfassers. Admins haben wie überall beide Rechte. Fremde Nachrichten können sie damit trotzdem nicht öffnen.
- **Absender:** Gerät und Konto des Absenders trägt er selbst aus dem geprüften Ausweis ein, nicht nach Angabe des Geräts.
- **Zustellen:** Kommt das Zielgerät erst später, wartet der Umschlag. Hat es den Empfang bestätigt, löscht der PC den Inhalt und merkt sich nur noch, dass dieser Umschlag schon da war. Spätestens nach 14 Tagen löscht er beides, auch nach einem Neustart.
- **Grenzen:** Ein Umschlag ist höchstens 64 KiB groß. Je absendendem Gerät warten höchstens 10.000. Was darüber hinausgeht, wartet auf den Hauptserver.
- **Datenbank und Protokoll:** Umschläge stehen in einer eigenen Tabelle, nicht im Verlauf. Ins Protokoll kommen weder Inhalt noch Beteiligte.
- **Die Person am PC** kann selbst Direktnachrichten schreiben und bekommen. Ihre App ist dabei ein Gerät wie jedes andere und verschließt die Nachrichten und Dateien ebenso, bevor der Teil für den temporären Server sie sieht.

Die Regeln zum Verschließen und Öffnen stehen in `ep-sync`, `client/envelope.rs` und `client/direct.rs`, die Schlüsselliste in `message_keys.rs`.

### Was der PC trotzdem erfährt

- welches Konto wann welchem anderen etwas schickt und wie viele Geräte die beiden haben
- wann ein Gerät es abgeholt hat
- die zufällige Kennung der Änderung, an der er Wiederholungen erkennt
- ungefähr, wie lang es ist. Die App füllt den Inhalt vor dem Verschlüsseln auf 1.024 Byte auf, größere auf die nächste Verdopplung. Eine Löschung sieht deshalb aus wie eine kurze Nachricht.
- wie viele Dateien an einer Nachricht hängen, wie groß jede ist und welches Gerät sie wann holt. Namen, Art und Inhalt kennt er nicht.
- die Prüfsumme des Eintrags, wenn Dateien daran hängen. Dieselbe nennt ihm später der Hauptserver, dann kann er sie löschen. Aus ihr lässt sich nichts ablesen, denn im Eintrag stecken zufällige Kennungen.

Er kann Umschläge zurückhalten oder löschen. Dann kommen die Nachrichten erst über den Hauptserver an. Lesen, ändern, vertauschen oder erfinden kann er sie nicht.

Auf dem Hauptserver ändert sich nichts: Wer ihn betreibt, kommt weiterhin an die gespeicherten Nachrichten. Er verteilt auch die Schlüssel, die Geräte vertrauen ihm also wie bisher.

### Sperren und verlorene Geräte

| Fall | Was gilt |
| --- | --- |
| Konto gesperrt oder gelöscht, abgemeldet, oder das Passwort wurde auf einem anderen Gerät geändert | Der Hauptserver löscht mit der Sitzung auch den Schlüssel. In der nächsten Liste fehlt das Gerät, und niemand verschließt mehr etwas dafür. |
| Recht zum Lesen entzogen | In der nächsten Liste fehlt der Schlüssel zum Verschlüsseln, und im nächsten Ausweis des Geräts fehlt das Recht. Darf das Konto auch nicht mehr schreiben, fehlt das Gerät ganz. |
| Die anderen haben seitdem keine Verbindung zum Hauptserver | Sie wissen davon nichts und benutzen ihre Liste, bis sie abläuft, also höchstens 14 Tage. Das ist dieselbe Grenze wie beim Ausweis. Der lokale Admin kann das Gerät am PC sperren, dann bekommt es keine Umschläge. |
| Gerät verloren oder gestohlen | Wer es öffnen kann, liest die Nachrichten, die darauf gespeichert sind. Mit dem geheimen Schlüssel ließen sich zusätzlich Umschläge öffnen, die jemand am PC aufgehoben hat. Fremde Nachrichten sind nie dabei. |
| App neu eingerichtet | Sie bekommt neue Schlüssel. Umschläge für die alten kann sie nicht öffnen und verwirft sie. Alles kommt über den Hauptserver. |

Einen regelmäßigen Wechsel der Schlüssel gibt es nicht. Er schützte nur alte Umschläge nach dem Diebstahl eines Geräts, und genau diese Nachrichten stehen dort ohnehin im Klartext. Dafür könnten Geräte, die lange keine Verbindung hatten, nach jedem Wechsel nichts mehr zustellen.

### Verfahren

Verschlossen wird mit **HPKE** nach [RFC 9180](https://www.rfc-editor.org/rfc/rfc9180.html), dem Standard für genau diesen Zweck: eine Nachricht an einen öffentlichen Schlüssel, ohne dass der Empfänger verbunden ist. Wir benutzen nur den fertigen Aufruf für einzelne Nachrichten und setzen nichts selbst zusammen.

| | |
| --- | --- |
| Verfahren | DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20-Poly1305, Modus „Base“ |
| `info` | fester Text mit Zweck und Version |
| `aad` | Kennung der Änderung, Gerät und Konto des Absenders, Konto des Empfängers, Gerät, für das der Umschlag ist |
| Inhalt | der unterschriebene Eintrag, dann die Schlüssel zu seinen Dateien, danach aufgefüllt |
| Dateien | ChaCha20-Poly1305 in Stücken von 64 KiB (STREAM), je Datei und Nachricht ein eigener zufälliger Schlüssel, siehe `lan_cipher.rs` |

- **Wer der Absender ist**, beweist nicht HPKE, sondern die Unterschrift im Eintrag. Der Modus „Base“ genügt deshalb.
- **Wiederholungen** erkennt HPKE nicht. Dafür gibt es die Kennung der Änderung, siehe [Empfangen](#empfangen).
- **Jeder Umschlag enthält die ganze Nachricht.** Ein gemeinsamer Schlüssel für alle Geräte sparte Platz, wäre aber ein eigenes Verfahren. Nachrichten sind höchstens 4.000 Zeichen lang. Nur Dateien liegen einmal für alle auf dem PC, ihr Schlüssel steckt in jedem Umschlag.
- **Neuere Verfahren:** In der Liste steht an jedem Schlüssel eine Nummer für das Verfahren. Kennt eine App sie nicht, behandelt sie den Schlüssel wie einen fehlenden. So lässt sich später eins ergänzen, das auch künftigen Quantencomputern standhält. Dafür gibt es bisher nur Entwürfe, darum ist es jetzt nicht dabei.

**Bibliothek:** [`hpke`](https://crates.io/crates/hpke) 0.15.3 vom Dezember 2026, Lizenz MIT oder Apache 2.0, reines Rust. Sie steckt über `age` (Backups) schon in unserer `Cargo.lock`. Nötig sind nur `alloc`, `getrandom`, `x25519` und `chacha`. Eine bezahlte Prüfung gab es laut ihren Autoren nicht, Cloudflare hat Version 0.8 selbst geprüft und keine Sicherheitslücke gefunden. Ein Test prüft sie zusätzlich gegen einen Testwert aus RFC 9180.

### Ältere Programme

- **Hauptserver ohne `/api/message-keys`:** Es gibt keine Liste, Direktnachrichten warten wie bisher.
- **Beitritt:** Umschläge und Empfangsbestätigungen sind neue Nachrichten im [Protokoll](#protokoll). Sie gehen nur an Gegenüber ab Version 7 des Beitritts. Alles andere gleicht mit älteren Apps weiter ab. Hat der PC noch eine ältere App, warten neue Dateien auf den Hauptserver, und die Oberfläche sagt es.
- **Dateien** in Direktnachrichten gehen ab Version 11 des Beitritts. Nimmt der PC noch keine, warten Nachrichten damit auf den Hauptserver. Hat nur der Empfänger eine ältere App, bekommt er die Nachricht gleich und ihre Dateien vom Hauptserver.
- **Hauptserver, die „Dateien herunterladen“ noch nicht allgemein in den Ausweis schreiben:** Nachrichten mit Dateien kommen an, die Dateien gibt der PC aber nicht heraus.
- **Ausweis und seine Anfrage** bleiben unverändert, denn ältere Server lehnen unbekannte Angaben in der Anfrage ab.

### Was die Tests zeigen

- Drei Geräte ohne Hauptserver: Die Nachricht kommt beim Empfänger und auf dem zweiten Gerät des Verfassers an. Danach hat der Hauptserver sie genau einmal. Dasselbe mit einer Löschung.
- Ein auffälliger Text steht nirgends in Datenbank und Protokoll des PCs und eines dritten Geräts.
- Eine Nachricht von jemandem mit „Direktnachrichten schreiben“, aber ohne „Direktnachrichten lesen“ kommt an. Das eigene zweite Gerät bekommt sie nicht.
- Veränderte, vertauschte, falsch adressierte und wiederholte Umschläge bewirken nichts. Ein vom PC genannter Schlüssel und eine Liste mit fremder Unterschrift oder nach Ablauf zählen nicht.
- Fehlt ein Schlüssel oder ein Recht, wartet die Nachricht, und die App sagt es.
- Dateien kommen beim Empfänger an, auch wenn der Verfasser am PC sitzt oder die App mittendrin schließt. Danach hat der Hauptserver jede Nachricht genau einmal, und auf dem PC liegt nichts mehr.
- Weder Inhalt noch Name einer Datei steht irgendwo auf dem PC. Ohne Umschlag oder ohne „Dateien herunterladen“ gibt er nichts heraus, und eine veränderte Datei fällt auf.
- Nach Abmelden und Sperren fehlt das Gerät in der nächsten Liste.
- Eine App mit älterer Version gleicht weiter ab.

## Einspringen und Zurückkehren

Jede angemeldete Desktop-App achtet darauf, ob sie einen Hauptserver erreicht. Fehlt Server 1, arbeitet sie zuerst mit [Server 2](ZWEITER-SERVER.md#wechsel-auf-den-geräten) weiter. Nach 30 Sekunden ohne beide sieht sie in ihrem Ausweis nach:

| Im Ausweis steht | Was die App tut |
| --- | --- |
| sie selbst als PC | Sie springt ein und meldet sich im lokalen Netz. |
| ein anderer PC | Sie sucht ihn. Fehlt er, hilft vielleicht [eine andere App](#wenn-der-pc-fehlt). Ist er eingesprungen, fragt sie an und gleicht nach der Annahme über ihn ab. Hat er Internet, erreicht sie [den Hauptserver über ihn](#wenn-der-pc-selbst-internet-hat). |
| kein PC | Sie sucht [eine andere App mit Internet](#wenn-der-pc-fehlt). Bis dahin arbeitet die Person allein weiter. |
| er ist abgelaufen | Die Person arbeitet allein weiter. |

- **Kurze Aussetzer** lösen nichts aus. Jeder gelungene Kontakt beginnt die 30 Sekunden von vorn.
- **Lehnt der Hauptserver die App ab**, etwa nach einer Sperre, ist er nicht ausgefallen. Dann springt niemand ein, und die App sucht auch keinen PC.
- **Kommt ein neuer Ausweis**, in dem ein anderer PC steht, andere Projekte oder kein temporärer Server mehr, gilt er sofort. Ein abgelöster PC hört auf, auch wenn der Hauptserver gleich wieder ausfällt.
- **Eine Anfrage** schickt die App je Ausfall von selbst, also erst nach dem nächsten Kontakt zum Hauptserver wieder. Wer abgelehnt oder rausgeworfen wurde, fragt nur auf Wunsch der Person noch einmal. Die App sieht trotzdem alle 30 Sekunden nach, ob der PC inzwischen Internet hat.
- **Reißt die Verbindung ab**, versucht die App zuerst die letzte Adresse und sucht dann neu. Die Pausen wachsen von 2 auf 30 Sekunden. Eine Annahme gilt dabei weiter.
- **Ein fremder PC** mit derselben Kennung hält nichts auf. Ohne den richtigen Schlüssel bekommt er den Ausweis nicht zu sehen, und die App probiert die nächste Adresse.
- **Entscheidungen des lokalen Admins** stehen auf dem PC in `lokale-geraete-….json`. Sie gelten auch nach einem Neustart und beim nächsten Ausfall, außer Annahmen nur für dieses Mal.
- **Zurück geht es**, wenn der PC den Hauptserver 60 Sekunden am Stück erreicht. Er beendet dann alle Verbindungen, nur [laufende Downloads](#dateien-kurz-teilen) reicht er noch zu Ende durch. Wer selbst noch kein Internet hat, verbindet sich gleich wieder und kommt über ihn zum Hauptserver. Der Abgleich mit dem Hauptserver läuft auf jedem Gerät die ganze Zeit daneben und holt alles nach, sobald er ihn erreicht.

### Was die App zeigt

| Wo | Was |
| --- | --- |
| Auf dem PC | „Dieser PC ist der temporäre Server“. Möchte ein Gerät herein, steht das unten auf jeder Seite und im Menü. Unter „Temporärer Server“ fallen die Entscheidungen. |
| Auf den anderen Geräten | ob die App den PC sucht, auf Einlass wartet, über ihn verbunden ist oder abgelehnt wurde. Nach einer Ablehnung gibt es „Noch einmal anfragen“. |

Solange ein Gerät über den PC arbeitet, erklärt ein Hinweis, dass erst der Hauptserver alles endgültig bestätigt. Ist der Hauptserver erreichbar, zeigt die App nur ihn.

Wer die App auf dem PC bedient, ist dort der lokale Admin und braucht dafür kein eigenes Passwort (entschieden am 22.12.2026, #306). Über Geräte entscheiden lässt sich nur an diesem PC. Zusätzliche Rechte in Projekten bekommt dadurch niemand.

Die Oberfläche steht in `ep-web`, `temp_server`, der Ablauf in `ep-app`, `temp_server.rs`, die Regel zum Einspringen in `ep-core`, `temporary_server_should_run`.

## Wenn der PC selbst Internet hat

Erreicht der festgelegte PC einen Hauptserver, aber andere Geräte im Netz nicht, reicht er sie dorthin weiter:

```
Gerät ── PC ── Hauptserver
  └─ eine TLS-Verbindung ─┘
```

Er ist dabei kein temporärer Server. Geräte bekommen von ihm keine Projekte, nur eine Leitung zum Hauptserver, und dieser prüft Anmeldung und Rechte wie immer.

1. **Melden:** Der PC meldet sich im lokalen Netz, solange er angemeldet ist und einen Hauptserver über HTTPS erreicht.
2. **Suchen:** Ein Gerät sucht ihn wie bei einem Ausfall nach 30 Sekunden ohne Hauptserver.
3. **Prüfen:** Der PC verlangt einen gültigen Ausweis. Der lokale Admin muss nichts entscheiden, denn Daten gibt der PC hier nicht heraus. Wen er gesperrt hat, der bleibt draußen.
4. **Weiterreichen:** Das Gerät nennt für jede Verbindung die Adresse. Der PC öffnet sie nur, wenn sie zu einem Hauptserver gehört, den er selbst kennt.

- **Alles geht darüber**, was die Desktop-App vom Hauptserver braucht: Abgleich, Dateien, Einstellungen, Updates und kurz geteilte Dateien. Nur sich neu anmelden kann ein Gerät so nicht, denn seinen Ausweis bekommt es erst mit der Anmeldung.
- **Direkt geht vor.** Alle 15 Sekunden versucht es das Gerät wieder selbst. Klappt das 60 Sekunden am Stück, verlässt es den PC.
- **Die Person am PC** sieht, wie viele Geräte an ihm hängen, und kann es beenden. Das gilt, bis sie es unter „Temporärer Server“ wieder erlaubt oder die App neu startet. Gefragt wird sie vorher nicht, denn einen PC legt nur ein Admin fest.
- **Verliert der PC sein Internet**, springt er nach 30 Sekunden wie sonst ein. Dann braucht jedes Gerät eine Annahme, außer es ist schon gemerkt. In der Zwischenzeit arbeiten alle allein weiter.
- **Wer selbst Internet hat**, bekommt vom PC die Antwort, dass er nicht gebraucht wird. Die Frage zum Weiterleiten erscheint dann nicht.

Der PC steht in `ep-app`, `temp_server/gateway.rs`, der Beitritt ohne Annahme in `ep-discovery`, `Host::as_gateway`. Den Abgleich legt `ep-sync` auf den Umweg, alles andere `ep-app` in `detour.rs`.

### Browser ohne Internet

Ein iPad, Handy oder Rechner ohne Desktop-App findet den PC nicht selbst, denn eine Website kann ihren Weg ins Netz nicht wählen. Das Gerät kann es: Dort trägt man im WLAN einmal eine automatische Proxy-Adresse ein. Danach geht die normale Website mit allen Funktionen über den PC.

1. **Einschalten:** Am PC schaltet es die Person unter „Temporärer Server“ einmal ein. Browser haben keinen Ausweis, darum ist es vorher aus. Die Einstellung bleibt nach einem Neustart.
2. **Eintragen:** Dort steht dann eine Adresse wie `http://192.0.2.7:8482/proxy.pac`. Auf iPad und iPhone gehört sie in die Einstellungen des WLANs, unter „Proxy konfigurieren“ und „Automatisch“.
3. **Verbinden:** Die Datei sagt dem Gerät, dass es nur für die Hauptserver und ihren Anmeldedienst den PC fragen soll. Es bittet ihn mit `CONNECT` um eine Leitung und verschlüsselt selbst bis zum Ziel.

- **Der PC öffnet nur Leitungen zu Hauptservern, die er selbst kennt, und zu ihrem Anmeldedienst**, und nur über HTTPS. Alles andere lehnt er ab, auch andere Ports.
- **Den Anmeldedienst nennt der Hauptserver**, zum Beispiel Keycloak. Der PC fragt ihn alle 10 Sekunden danach. Eine geänderte Adresse gilt also ohne Neustart der App. Geräte merken sich die Proxy-Datei aber eine Weile. Geht das Anmelden nach einem Wechsel nicht, hilft es, das WLAN am Gerät kurz auszuschalten.
- **Jedes Gerät im Netz kann diesen Weg benutzen**, solange er eingeschaltet ist. Es kommt damit nur bis zur Anmeldung des Hauptservers und zum Anmeldedienst. Erreicht der PC beide nur über ein VPN, sind sie damit auch für das lokale Netz erreichbar.
- **Ohne den PC geht es direkt.** Antwortet er nicht, soll das Gerät den Hauptserver selbst versuchen, das steht so in der Datei. Solange der PC da ist, geht die Website über ihn, auch wenn das Gerät selbst Internet hat.
- **Beenden** trennt auch alle Browser sofort. Am PC zählt jedes Gerät einmal, egal wie viele Leitungen es hat, und bekommt höchstens 32.

Das steht in `ep-app`, `temp_server/browser_way.rs`.

## Über ein anderes Gerät zum Hauptserver

Hat am Veranstaltungsort nur ein Laptop Internet und der festgelegte PC nicht, kommen trotzdem alle Änderungen beim Hauptserver an. Dieser Laptop ist dann die Brücke:

```
Gerät ── PC ── Brücke ── Hauptserver
  └────── eine TLS-Verbindung ──┘
```

Jedes Gerät gleicht dabei selbst mit dem Hauptserver ab, mit der eigenen Anmeldung und demselben Ablauf wie [sonst](ABGLEICH.md). PC und Brücke reichen nur Bytes durch. Die Verschlüsselung beginnt auf dem Gerät und endet beim Hauptserver. Deshalb kann keiner von beiden etwas lesen, und ändert jemand unterwegs ein Byte, bricht die Verbindung ab.

1. **Finden:** Jede Desktop-App mit einem Ausweis, der einen anderen PC nennt, sucht ihn alle 30 Sekunden, auch wenn sie den Hauptserver selbst erreicht. Braucht er keine Brücke, weil er selbst Internet hat, sagt er das, und die App fragt nicht.
2. **Fragen:** Findet ihn eine App mit Internet, fragt sie die Person, ob andere darüber zum Hauptserver dürfen, und warnt vor dem Datenvolumen. Erst nach dem Ja fragt sie am PC an. Dort lässt der lokale Admin sie herein wie jedes andere Gerät.
3. **Melden:** Das Gerät meldet dem PC, ob es selbst einen Hauptserver erreicht und die Person zugestimmt hat, und danach jede Änderung.
4. **Wählen:** Der PC nimmt das erste, das sich gemeldet hat, und bleibt dabei, denn jeder Wechsel bricht Übertragungen ab. Er sagt allen, wessen Gerät es ist.
5. **Verbinden:** Will ein Gerät zum Hauptserver, öffnet es eine zweite Verbindung zum PC und nennt die Adresse. Der PC gibt der Brücke den Auftrag. Sie verbindet sich mit dem Hauptserver und meldet sich mit der Kennung des Auftrags beim PC, der beide Leitungen zusammensteckt.

| Fällt aus | Was geschieht |
| --- | --- |
| die Brücke oder ihr Internet | Der PC nimmt das nächste Gerät. Der Abgleich beginnt dort, wo der Hauptserver zuletzt bestätigt hat. Was er schon kennt, speichert er nicht doppelt. |
| die Brücke antwortet nur nicht | Nach 4 Sekunden versucht es der PC beim nächsten Gerät. Das bisherige kommt erst wieder dran, wenn kein anderes da ist. |
| der PC | Wie ohne Brücke: Alle arbeiten allein weiter, bis er zurück ist. |

- **Direkt geht vor.** Den Umweg nimmt ein Gerät nur, wenn es keinen Hauptserver selbst erreicht. Alle 15 Sekunden versucht es das wieder.
- **Der PC bleibt temporärer Server**, solange er nur über die Brücke zum Hauptserver kommt. Sonst endete mit ihm auch der Umweg. Auch die Brücke arbeitet weiter über ihn.
- **Zwei Hauptserver:** Es gelten dieselben Regeln wie [ohne Umweg](ZWEITER-SERVER.md#wechsel-auf-den-geräten), Server 1 geht also vor.
- **Die Brücke spricht nur Hauptserver an.** Sie vergleicht jede Adresse mit denen, die sie selbst kennt, und nimmt nur verschlüsselte. Alles andere lehnt sie ab, auch wenn der PC es verlangt.
- **Von selbst geht nur der Abgleich über die Brücke**, also Änderungen in allen Projekten, Chat, Wiki, Material und Entscheidungen, und dazu [kleine Dateien](#kleine-dateien-über-die-brücke). Kurz geteilte Dateien brauchen [jedes Mal eine Zustimmung](#über-die-brücke-online-teilen). Größere Dateien, Anmelden und Einstellungen warten auf eigenes Internet. Die App zeigt den Hauptserver dafür weiter als nicht erreichbar.
- **Die Erlaubnis** gilt, bis die Person sie beendet, die App schließt oder das Gerät den PC länger als 10 Minuten nicht gesehen hat. Danach fragt die App neu, denn vielleicht hängt sie inzwischen am Mobilfunk.

Ob ein Gerät über Mobilfunk verbunden ist, lässt sich nicht zuverlässig erkennen: Der Hotspot eines Handys sieht aus wie jedes WLAN. Darum fragt die App immer.

Welches Gerät die Brücke ist, entscheidet `Bridges` in `ep-core`. Die Leitungen stehen in `ep-app`, `bridge.rs`, der Umweg im Abgleich in `ep-sync`, `client/way.rs`. Ältere Apps kennen keine Brücke und bekommen dazu auch keine Nachrichten.

### Kleine Dateien über die Brücke

Dateien aus Projekten, Chat und GDTF-Ablage bis 10 MB lassen sich über die Brücke hoch- und herunterladen. Die Frage an ihre Person nennt diese Grenze, das Ja gilt also auch dafür.

- **Größere warten** auf eigenes Internet und gehen dann von selbst weiter. In der Liste steht bei jeder, warum. Kleinere, die danach kommen, hält das nicht auf.
- **Der Abgleich geht vor**, in beide Richtungen und nach denselben Regeln wie beim [Teilen über die Brücke](#über-die-brücke-online-teilen).
- **Niemand unterwegs liest mit.** Auch hier geht die Verschlüsselung vom Gerät bis zum Hauptserver. Die Person an der Brücke sieht, wie viel schon übertragen wurde.
- **Bilder, Ton und Video laden erst nach einem Klick**, auch die kleinen in der Dateiliste fehlen so lange. Sonst verbrauchte schon ein Blick in den Chat fremdes Datenvolumen.
- **Nicht dabei** sind 3D-Modelle, Plugins und der Vergleich zweier Fassungen.

Die Grenze steht als `LARGEST_BRIDGED_FILE` in `ep-core`. Die App prüft sie auf dem Gerät, das die Datei schickt oder lädt, siehe `ep-app`, `server.rs`. Die Brücke sieht nur verschlüsselte Bytes und kann sie nicht prüfen. Der PC meldet jedem Gerät, ob gerade eine Brücke dafür da ist, und bestellt dort eigene Leitungen. Das gibt es ab Version 4 des Beitritts. Über eine ältere Brücke gehen nur Abgleich und Tempshares.

## Wenn der PC fehlt

Ist der festgelegte PC aus oder gar nicht vor Ort, reicht eine andere Desktop-App mit Internet die übrigen weiter:

```
Gerät ── App mit Internet ── Hauptserver
  └───── eine TLS-Verbindung ─────┘
```

1. **Suchen:** Nach 30 Sekunden ohne Hauptserver sucht ein Gerät zuerst den PC. Findet es ihn nicht, meldet es sich im Netz als suchend. Die Meldung ist bei allen gleich und verrät nicht, wer sucht.
2. **Fragen:** Eine App mit Internet sieht alle 30 Sekunden nach. Sucht jemand, fragt sie die Person und warnt vor dem Datenvolumen. Erst nach dem Ja meldet sie sich als Helfer und nimmt Verbindungen an.
3. **Prüfen:** Beide verbinden sich mit TLS 1.3 und beweisen dabei ihren Geräteschlüssel. Dann zeigt das suchende Gerät seine [Karte](#ausweis) und danach der Helfer seine. Stimmt eine nicht, ist die Verbindung sofort zu Ende. Erst wenn beide stimmen, zeigt das Gerät seinen Ausweis.
4. **Weiterreichen:** Wie beim PC nennt das Gerät für jede Verbindung die Adresse, und der Helfer öffnet sie nur, wenn sie zu einem Hauptserver gehört, den er selbst kennt.

- **Nur der Abgleich geht darüber**, wie bei der [Brücke](#über-ein-anderes-gerät-zum-hauptserver). Der temporäre Server fehlt ja, also geben sich die Geräte untereinander keine Projekte.
- **Der PC geht vor.** Das Gerät sucht ihn weiter. Ist er wieder da, endet der Weg über die andere App, und alles läuft wie sonst.
- **Fällt der Helfer aus** oder verliert er sein Internet, bleibt alles auf dem Gerät, bis er zurück ist oder ein anderer hilft. Der Abgleich beginnt dort, wo der Hauptserver zuletzt bestätigt hat.
- **Die Erlaubnis** gilt so lange wie bei der Brücke. Ist fünf bis zehn Minuten niemand mehr da, nimmt der Helfer keine Verbindungen mehr an.
- **Auch ohne festgelegten PC** geht es. Es reicht, dass beide einen gültigen Ausweis haben.
- **Eine gefälschte Suche** kann nur die Frage auslösen. Wer keine gültige Karte hat, bekommt danach keine Antwort.

Karten gibt es erst mit einem Ausweis von einem aktuellen Hauptserver. Ältere Apps nehmen an diesem Weg nicht teil.

Das steht in `ep-app`, `temp_server/neighbours.rs`, der Beitritt in `ep-discovery`, `Host::as_neighbour` und `join_neighbour`, die Karte in `ep-sync`, `DeviceCard`.

## Dateien im Projekt über den PC

> **Gebaut (#481).** Der festgelegte PC hält die Dateien bereit, die anderen Desktop-Apps laden sie ohne Hauptserver von ihm, und auch Neues und Änderungen gehen über ihn.

Der PC hält die Dateien der für ihn festgelegten Projekte schon vor einem Ausfall bereit. Fällt der Hauptserver aus, laden die anderen Desktop-Apps sie von ihm und geben neue an ihn weiter. Dabei gilt:

- **Der PC speichert auch Dateien, die die Person an ihm nicht sehen darf.** Der Hauptserver schickt ihm deshalb alles verschlüsselt und ohne Schlüssel.
- **Die Schlüssel haben nur Geräte, deren Person die Datei sehen darf.** Sie bekommen sie vorher vom Hauptserver.
- **Der PC gibt eine Datei nur heraus**, wenn das Gerät mit einer Unterschrift des Hauptservers zeigt, dass es sie haben darf.

### Vorher: Der PC holt die Dateien

1. Der Hauptserver hat einen geheimen Zufallswert. Aus ihm und der Prüfsumme eines Inhalts berechnet er dessen Kennung und Schlüssel (BLAKE3 mit Schlüssel). Beides bleibt immer gleich. Ohne den Zufallswert lässt sich weder von der Kennung auf den Inhalt schließen noch umgekehrt.
2. Der festgelegte PC fragt mit `POST /api/lan-files/contents` und bekommt eine Liste mit Kennungen und Größen, sonst nichts: keine Namen, keine Ordner, keine Prüfsummen und keine Schlüssel. Nur dieser PC bekommt sie, und er beweist dafür seinen Geräteschlüssel wie beim [Ausweis](#ausweis).
3. Er lädt mit `GET /api/lan-files/content`, was ihm fehlt, die kleinsten Dateien zuerst. Nach einer Unterbrechung geht es an derselben Stelle weiter. Über das Internet einer anderen Person lädt er dafür nichts. Auf der Festplatte lässt er mindestens 5 GB frei. Reicht der Platz nicht, meldet er das und versucht es weiter.
4. Was nicht mehr auf der Liste steht, löscht er: gelöschte Dateien, frühere Fassungen und Projekte, die ein Admin abgewählt hat. Bereit liegt immer nur die geltende Fassung.

Auch Dateien, die die Person am PC sehen darf, liegen dort so. Ihre App bekommt die Schlüssel dazu wie jedes andere Gerät. So gibt es nur einen Weg, und ein Entzug wirkt überall gleich.

### Vorher: Jedes Gerät bekommt seine Dateiliste

Der Hauptserver stellt jeder Desktop-App für jedes bereitgestellte Projekt zwei Teile aus:

| Teil | Inhalt | Wer sieht ihn? |
| --- | --- | --- |
| Zugriff, unterschrieben wie der Ausweis | Schlüssel des Geräts, Projekt, Ablauf nach 14 Tagen, ob die Person dort alle Dateien sieht, die Kennungen aller Dateien und Ordner, die sie sieht, jeweils mit der des Ordners darüber, und die Kennungen der Inhalte, die sie laden darf | das Gerät und der PC |
| Schlüssel | zu jedem dieser Inhalte die Prüfsumme und der Schlüssel, dazu, ob er nur zum Ansehen gedacht ist | nur das Gerät |

Was jemand sehen darf, entscheidet dabei dieselbe Regel wie beim [Abgleich](ABGLEICH.md#dateien-nur-für-leute-mit-zugriff). Fehlt „Dateien herunterladen“, stehen nur Inhalte darin, die der Event Planner selbst anzeigt, und die App bietet nur das Ansehen an. Das prüft der Hauptserver wie beim [Ansehen](server.md#dateien-hoch--und-herunterladen) vorher am Inhalt.

Die App fragt zusammen mit dem Ausweis nach, mit `POST /api/lan-files/access`, und nennt die Prüfsumme ihrer Listen. Eine neue bekommt sie nur, wenn sich etwas geändert hat oder ihre mindestens eine Stunde alt ist. Beim Abmelden löscht sie die Listen.

**Lange Listen** gehen in mehreren Teilen an den PC, denn eine Nachricht im Abgleich ist höchstens 4 MiB groß. Jeder Teil ist einzeln unterschrieben und nennt Gerät, Projekt, Zeitpunkt der Ausstellung, seine Nummer und die Zahl aller Teile. Der PC benutzt die Liste erst, wenn alle Teile derselben Ausstellung da sind. Vorher gibt er aus dem Projekt keine Dateien heraus und sagt dem Gerät, was fehlt.

### Ohne Hauptserver: Laden

1. Name, Ordner und Größe kennt das Gerät schon aus dem Abgleich mit dem Hauptserver.
2. Für Dateien öffnet es eine zweite Verbindung, damit große den Abgleich nicht aufhalten.
3. Darauf fragt es nach einem Stück eines Inhalts. Kennt der PC die Liste des Geräts noch nicht, sagt er das, und das Gerät zeigt ihm den ersten Teil. Der PC prüft Unterschrift, Ablauf, Schlüssel des Geräts und Projekt. Zeigt ein Gerät später eine ältere Liste, gilt die neuere weiter.
4. Der PC liefert nur Inhalte, die in der Liste stehen, und nur, was er vollständig hat. Einem Gerät, das er herausgeworfen hat, liefert er nichts.
5. Das Gerät entschlüsselt jedes Stück. Bei einer ganzen Datei prüft es zuletzt die Prüfsumme aus dem Verlauf. Stimmt sie nicht, verwirft es alles. Der PC kann also keine andere Datei unterschieben. Beim Abspielen kommen nur einzelne Stücke an. Dort zeigt die Verschlüsselung, dass sie echt sind.

**Beschädigtes auf dem PC** merkt er selbst nicht, denn ihm fehlt der Schlüssel. Das kann nach einem Stromausfall mitten im Laden vorkommen. Ein Gerät, das ein Stück nicht öffnen kann, meldet ihm den Inhalt, und der Admin sieht, dass eine Datei fehlt. Sobald der Hauptserver zurück ist, holt der PC sie neu. Bis dahin behält er die alte, denn das Gerät kann sich irren. Melden kann ein Gerät nur, was es auch laden darf.

**Die Person am PC** öffnet Dateien mit ihrer eigenen Liste aus demselben verschlüsselten Ordner. Was sie nicht sehen darf, geht auch dort nicht auf. [Offline behaltene Dateien](ARCHITEKTUR.md#dateien-offline-behalten) holen die Apps ebenfalls vom PC, wenn eine neue Fassung fehlt.

Ansehen, Abspielen und Herunterladen gehen damit wie sonst. Für das Vergleichen zweier Fassungen fehlen die früheren, das wartet auf den Hauptserver.

### Ohne Hauptserver: Neues und Änderungen

Neue Dateien, neue Fassungen, Umbenennen, Verschieben und Löschen laufen im Abgleich mit. Der PC nimmt sie an, wenn das Gerät in diesem Projekt „Dateien schreiben“ hat und die Datei sowie der Ordner, in den sie soll, für das Gerät sichtbar sind. Ohne Ordner, also ganz oben im Projekt, genügt das Recht.

Wer „Dateien schreiben“, aber nicht „Dateien lesen“ hat, kann über den PC nichts abgeben. Neue Dateien dieser Person warten auf den Hauptserver, und die App sagt es.

Für Dateiänderungen gibt es eigene Nachrichten, damit der PC eine Dateiänderung nie für etwas anderes hält.

**Wer bekommt sie?** Immer zuerst: „Dateien lesen“ in diesem Projekt. Dazu muss eins davon zutreffen:

| Änderung | Wer sie bekommt |
| --- | --- |
| an einer vorhandenen Datei oder einem Ordner | wer sie laut Liste sieht |
| neue Datei oder neuer Ordner in einem Ordner | wer diesen Ordner sieht, und der Verfasser |
| neue Datei oder neuer Ordner ohne Ordner darüber | nur der Verfasser |
| Verschieben in einen anderen Ordner | wer den Eintrag und auch den neuen Ordner sieht, und wer verschoben hat. Ganz nach oben verschoben: nur wer verschoben hat. |
| jede | wer in diesem Projekt alle Dateien sieht |

**Nach dem Verschieben** gilt die strengere Regel weiter, für den Eintrag und für alles, was darin liegt oder später hineinkommt, über alle Ebenen. Der PC geht dafür von der Datei aus nach oben, solange der Ordner darüber in der Liste des Geräts steht. Wurde einer davon während des Ausfalls verschoben, muss das Gerät auch dessen neuen Ordner sehen, und für diesen gilt dieselbe Prüfung. Steht der Ordner über einer Datei nicht in der Liste, ist sie dort selbst freigegeben. Dann ändert das Verschieben des Ordners nichts daran.

Im Zweifel bekommt sie ein Gerät erst über den Hauptserver. Freigaben ändern geht weiter nur mit ihm.

**Der Inhalt** einer neuen Datei geht zuerst an den PC, in Teilen und mit Prüfsumme wie beim Hauptserver. Erst wenn er vollständig ist, gibt der PC den Eintrag weiter. Laden darf ihn, wer den Eintrag bekommt und „Dateien herunterladen“ hat. Fehlt dieses Recht, prüft der PC Endung und Anfang des Inhalts mit derselben Regel wie der Hauptserver (`preview.rs` in `ep-core`). Was der Event Planner selbst anzeigt, gibt er zum Ansehen heraus. Alles andere bekommt die Person nicht, und die App sagt, welches Recht fehlt.

**Die Prüfsumme allein genügt nicht.** Sie steht im Eintrag, also kennt sie auch, wer die Datei nicht herunterladen darf. Der PC gibt einen neuen Inhalt deshalb nur heraus, wenn die Person, die ihn in die Datei oder Nachricht eingetragen hat, ihn selbst zum PC gebracht hat. Das merkt er sich je Konto, auch über einen Neustart. Bringen zwei Personen denselben Inhalt, müssen ihn beide ganz senden. Der PC sagt der zweiten nicht, dass er ihn schon hat. Eine Ausnahme gibt es bei Dateien, wie beim Hauptserver: Wer den Inhalt in einer anderen Datei desselben Projekts sieht, darf ihn dort noch einmal eintragen, etwa um bei einem Konflikt beide Fassungen zu behalten. Dafür braucht der PC die Dateiliste dieser Person. Nach seinem Neustart geht es erst wieder, wenn ihr Gerät verbunden ist.

**Der Hauptserver bekommt alles genau einmal**, und zwar vom Gerät des Verfassers. Bisher steht eine Datei erst im Verlauf, wenn der Hauptserver ihren Inhalt hat, und ohne Inhalt lehnt er den Eintrag endgültig ab. Deshalb:

1. Das Gerät schreibt und unterschreibt den Eintrag schon für den PC. Dem Hauptserver schickt es ihn noch nicht.
2. Ist der Hauptserver zurück, lädt es zuerst den Inhalt hoch und schickt dann genau diesen Eintrag mit derselben Kennung.
3. Spätere Änderungen an derselben Datei warten so lange, auch die der anderen: Löscht jemand am PC eine neue Datei oder gibt ihr eine neue Fassung, schickt das eigene Gerät das erst, wenn der Hauptserver die Datei vom Verfasser hat. Käme die Löschung zuerst, wüsste er nicht, was sie löscht, und lehnte die Datei selbst ab. Alles andere geht sofort.

Bis dahin liegt der Inhalt in der App des Verfassers. Dort übersteht er Neustart und Abmelden, und die Person öffnet die Datei von diesem Rechner. Weist der Hauptserver schon den Inhalt ab, etwa weil die Datei zu groß ist, schickt die App den Eintrag trotzdem. So erfahren alle von der Ablehnung.

Lehnt der Hauptserver den Eintrag ab, verschwindet er [auf allen anderen Geräten](ABGLEICH.md#ablehnungen). Beim Verfasser bleiben Datei und Grund stehen.

### Wie die Dateien auf dem PC geschützt sind

| Was | Auf der Festplatte des PCs |
| --- | --- |
| Dateien vom Hauptserver | verschlüsselt. Den Schlüssel hat der PC nicht, außer die Person dort darf die Datei selbst sehen. |
| Namen und Ordner, die sie nicht sehen darf | gar nicht. Zu sehen sind nur Zahl und Größe der Dateien und zufällige Kennungen. |
| Was während eines Ausfalls in Projekten, ihrem Chat, der GDTF-Ablage und bei Plugins dazukommt | **nicht verschlüsselt**, mit Namen und Inhalt. Die Oberfläche zeigt es der Person nicht, wenn sie es nicht sehen darf. |
| Dateien aus [Direktnachrichten](#direktnachrichten-über-den-pc) | verschlüsselt. Den Schlüssel hat der PC nicht, außer die Person dort hat die Nachricht geschrieben oder bekommen. |

Das Vorletzte ist wie beim [Chat der Projekte](#chat-der-projekte): Ohne Hauptserver kann niemand einen Schlüssel an alle verteilen, die eine neue Datei sehen dürfen. Der PC löscht den Inhalt, sobald sein Hauptserver darüber entschieden hat, spätestens nach 14 Tagen, und die Einträge mit dem nächsten Abgleich. Lässt ein neuer Inhalt auf der Festplatte weniger Platz als die Reserve übrig, nimmt er ihn nicht an, und die Datei wartet auf den Hauptserver.

Unter macOS und Linux darf nur das eigene Benutzerkonto den Ordner lesen, unter Windows schützt ihn der Ordner des Benutzers. Ist der PC nicht mehr festgelegt, oder meldet sich sein Konto ab, löscht die App alle diese Dateien. Einträge, die der Hauptserver noch nicht kennt, etwa weil das Gerät des Verfassers noch fehlt, bleiben gespeichert. Die App zeigt sie ihrer Person auch dann nicht, wenn sie sie nicht sehen darf.

**Das liest der Admin beim Festlegen**, mit den echten Zahlen und Namen:

> Der PC von Kim speichert alle Dateien der ausgewählten Projekte, zurzeit 12,4 GB. Dateien, die Kim nicht sehen darf, sind dort verschlüsselt und lassen sich nicht öffnen. Was ohne Hauptserver neu dazukommt, ist auf dem PC nicht verschlüsselt. Nimm deshalb einen PC, dessen Person du vertraust.

**Danach sieht er dort**, wie viele Dateien auf dem PC bereitliegen, wie viel Platz sie brauchen, wie viele noch fehlen und warum, zum Beispiel weil der Platz auf der Festplatte nicht reicht. Der PC meldet das dem Hauptserver, wenn er nach der Liste fragt, also etwa alle 30 Sekunden und sobald er mit dem Laden fertig ist. Dabei steht, von wann die Angabe ist.

### Was trotzdem möglich bleibt

- **Entzug:** Verliert jemand den Zugriff, wirkt das auf einem Gerät ohne Hauptserver erst, wenn die Liste abläuft, also nach höchstens 14 Tagen. Wer eine ältere Liste zeigt, die noch gilt, bekommt, was darin steht. Beides ist wie beim Ausweis.
- **Der PC erfährt**, wie viele Dateien jemand sieht und wann welches Gerät welche Kennung lädt.
- **Wer PC und Gerät zugleich hat**, zum Beispiel weil jemand mit Zugriff seine Schlüssel weitergibt, kann die Datei öffnen. Diese Person könnte sie auch gleich selbst weitergeben.
- **Doppelter Platz:** Behält die Person am PC eine Datei zusätzlich offline, liegt sie zweimal da.

### Verschlüsselung der Dateien

Verschlüsselt wird mit ChaCha20-Poly1305 in Stücken von 64 KiB nach dem Verfahren STREAM. Jedes Stück hat eine Nummer, das letzte ist gekennzeichnet. Vertauschte, fehlende oder veränderte Stücke fallen deshalb auf. Der Schlüssel gilt nur für einen Inhalt, darum kommt bei jeder Anfrage dasselbe heraus: Der Hauptserver braucht keine zweite Kopie, und eine Übertragung lässt sich an jeder Stelle fortsetzen. Zum Abspielen lässt sich auch mitten in der Datei beginnen.

Dafür nehmen wir [`aead-stream`](https://crates.io/crates/aead-stream) 0.6.0 vom Juni 2026 aus RustCrypto, Lizenz MIT oder Apache 2.0. Es baut auf `chacha20poly1305` auf, das der Server schon benutzt.

Server 2 bekommt den geheimen Zufallswert mit und stellt Listen auch aus, während er einspringt. Er steckt auch im Backup. Gibt es noch keinen, legt ihn nur Server 1 an.

Was jemand sieht, entscheidet `lan_files.rs` in `ep-core`. Die Nachrichten stehen in `lan_files.rs`, die Verschlüsselung in `lan_cipher.rs` in `ep-sync`. Wie ein Gerät vom PC lädt und was der PC dabei prüft, steht in `lan_transfer.rs` in `ep-sync`. Das Holen und Löschen auf dem PC steht in `lan_stock.rs` in `ep-app`, die Listen und das Öffnen der Dateien auf jedem Gerät in `lan_files.rs`.

Wer eine neue oder geänderte Datei sieht, entscheidet `lan_file_changes.rs` in `ep-core`. `new_files.rs` in `ep-app` bewahrt neue Inhalte auf, bringt sie zum Hauptserver und gibt am PC die der anderen heraus.

### Dateien und ältere Programme

- Ein älterer Hauptserver stellt keine Listen aus. Dann warten Dateien wie bisher.
- Alle neuen Nachrichten zwischen Gerät und PC gehen nur an Gegenüber, deren Version des Beitritts sie kennt. Alles andere gleicht mit älteren Apps weiter ab.

### Aufteilung beim Bauen

1. **Hauptserver** (gebaut): Kennungen, Schlüssel, verschlüsselte Auslieferung und beide Listen
2. **PC** (gebaut): holt und löscht Dateien, dazu Hinweis und Anzeige für den Admin
3. **Laden vom PC** (gebaut): ansehen, abspielen, herunterladen und offline behalten
4. **Neues und Änderungen** über den PC (gebaut)

Jeder Teil bringt seine Tests mit. Neben denen aus #481 gehören dazu:

- Ein Ordner wird während des Ausfalls verschoben. Wer ihn nur über den alten Platz sah, bekommt weder neue Fassungen noch neue Dateien daraus, auch nicht aus Unterordnern. Eine einzeln freigegebene Datei darin bekommt er weiter.
- Eine neue Datei ohne Ordner bekommen nur der Verfasser und wer alle Dateien sieht.
- Ohne „Dateien herunterladen“ gibt der PC eine neue Datei nur heraus, wenn der Event Planner sie anzeigt. Ein umbenanntes Archiv gibt er nicht heraus.
- Fehlt ein Teil einer langen Liste oder stammt er aus einer anderen Ausstellung, gibt der PC nichts heraus.


## Mitlesen im Browser

Wer keine Desktop-App hat, öffnet auf einem Handy oder Rechner im selben Netz die Adresse, die auf dem PC unter „Temporärer Server“ steht, auch als QR-Code. Browser haben keinen Ausweis, und ohne HTTPS kann jemand im Netz mitlesen. Darum gilt für sie:

- **Nur lesen.** Der PC nimmt von Browsern keine Änderungen an. Er hat dafür auch keine Adresse.
- **Erst nach einer Entscheidung am PC.** Der Browser nennt einen Namen und zeigt einen vierstelligen Code. Am PC steht beides. Der Name ist selbst eingetippt, darum zählt der Vergleich des Codes.
- **Nur, wenn die Person am PC in allen bereitgestellten Projekten „Projekte lesen“ darf.** Sonst liefert der PC keine Website aus. Sie sähe sonst im eigenen Browser, was sie nicht sehen darf.
- **Nur die ausgewählten Projekte**, und davon nur, was die Seite zeigt: Name, Location, Dauer, Notiz, Aufgaben, Packliste mit den Namen des Materials und die geplanten Geräte mit Stromkreis und DMX-Adresse. Den Verlauf und alles andere behält der PC.
- **Kein Passwort.** Die Seite fragt nie danach und sagt, dass die Verbindung nicht verschlüsselt ist.
- **Nichts wird gespeichert.** Bricht die Verbindung ab, verschwinden die Projekte, und die Seite sagt, warum. Kommt der PC zurück, geht es von selbst weiter.

| Der lokale Admin | Wirkung |
| --- | --- |
| lässt herein | Der Browser sieht die Projekte und bekommt Neues sofort. |
| lässt den Haken „Beim nächsten Mal ohne Anfrage hereinlassen“ stehen | Der PC merkt sich den Browser auch für die nächsten Ausfälle. |
| lehnt ab oder wirft raus | Der Zugang endet sofort. Die Person darf noch einmal anfragen. |
| wirft alle raus | Auch alle Browser verlieren den Zugang und müssen neu anfragen. |

Sperren lässt sich ein Browser nicht, denn ein neues Fenster wäre schon ein neuer Browser. Anfragen kosten dafür wenig: Je Adresse sind höchstens fünf offen, und wer die Seite schließt, verschwindet nach einer Minute aus der Liste. Ist ein Hauptserver zurück, endet der Zugang für alle, und die Seite zeigt den Weg dorthin. Beim nächsten Ausfall fragen Browser neu an, außer der PC hat sie sich gemerkt:

- **Erkannt** wird ein gemerkter Browser an seinem Cookie. Es gehört zur Adresse des PCs. Bekommt der PC im Netz eine andere, fragt der Browser neu an.
- **14 Tage nach dem letzten Besuch** verfällt es. Wer die Daten des Browsers löscht oder ein privates Fenster nutzt, fragt ebenfalls neu an.
- **Ohne HTTPS kann jemand im Netz das Cookie mitlesen** und damit selbst mitlesen, bis es verfällt. In fremden Netzen ist es sicherer, den Haken wegzunehmen. „Alle rauswerfen“ macht jedes Cookie ungültig.
- **Auf dem PC** stehen gemerkte Browser in `lokale-browser-….json`. Die Liste zeigt sie auch zwischen zwei Ausfällen, dort lassen sie sich rauswerfen.

| Anfrage | Wirkung |
| --- | --- |
| `GET /api/local?seen=…` | wartet bis zu 10 Sekunden auf Neues und liefert, wie es um diesen Browser steht, nach der Annahme mit den Projekten |
| `POST /api/local` mit `name` | fragt an. Die Antwort setzt ein Cookie mit einem zufälligen Geheimnis von 128 Bit. |

Der PC benutzt dafür Port 8480. Ist er belegt, nimmt er einen freien, und die Adresse ändert sich. Alle anderen Adressen liefern nur die Dateien der Website. Der Zugang steht in `ep-app`, `lan_website.rs`, was ein Browser zu sehen bekommt, in `lan_projects.rs`, die Seite in `ep-web`, `lan_page.rs`.

## Dateien kurz teilen

Mit „Kurz teilen“ gibt eine Desktop-App auch ohne Internet Dateien weiter. Der PC reicht sie durch wie sonst der Hauptserver und speichert nichts davon, siehe [Tempshare](ARCHITEKTUR.md#tempshare).

- **Wer teilen darf**, steht im Ausweis: Admins und alle mit dem Recht „Kurz teilen“. Das gilt auch für die Person am PC. Browser können hier nicht teilen, denn sie haben keinen Ausweis.
- **Wer laden darf:** jeder mit dem Link, ohne Konto und ohne Annahme (E15). Ein Passwort ist freiwillig.
- **Eigener Zugang:** Seite und Dateien liefert der PC auf Port 8481 aus, getrennt von der Website für Browser. Ist er belegt, nimmt er einen freien. Unter diesem Port gibt es nur die geteilten Dateien, keine Projekte. Er ist nur offen, solange jemand teilt.
- **Der Code** enthält die Adresse, unter der das Gerät den PC erreicht. Ändert sie sich, sucht das Gerät ihn neu, und nach höchstens etwa einer halben Minute steht der neue Code da. Link und Passwort bleiben gleich.
- **Mit Internet** meldet die App denselben Tempshare auch am Hauptserver an und zeigt beide Codes. Fällt ein Weg aus, geht der andere weiter.

| Fall | Was mit den Tempshares am PC geschieht |
| --- | --- |
| Der lokale Admin wirft alle raus | Alle enden sofort, auch die des PCs selbst. Wer danach wieder hereinkommt, muss neu teilen. |
| Er lehnt ein Gerät ab oder sperrt es | Dessen Tempshares enden sofort. |
| Ein Gerät ist weg | 60 Sekunden warten, dann enden seine Tempshares. |
| Der Ausweis läuft ab | Die Tempshares des Geräts enden. |
| Der PC hört auf, weil ein Hauptserver zurück ist | Laufende Downloads reicht er noch zu Ende durch, neue nimmt er nicht mehr an. Dafür gilt der Code des Hauptservers. |

Für die letzten Downloads nach der Rückkehr eines Hauptservers gilt:

- **Sie enden spätestens, wenn der Tempshare abläuft.** Wer verlängert, verlängert auch sie. „Alle rauswerfen“, Ablehnen und Sperren beenden sie sofort.
- **Der Zugang auf Port 8481 bleibt so lange offen**, aber der Code führt dort zu nichts Neuem. Nach dem letzten Download wartet der PC noch 5 Sekunden, falls eine App eine Prüfsumme braucht, und schließt ihn dann. Teilt die Person am PC selbst etwas [direkt](ARCHITEKTUR.md#tempshare), bleibt er dafür offen.
- **Reißt die Verbindung des Geräts zum PC ab**, brechen sie ab, denn eine neue nimmt er nicht mehr an. Bricht der Empfänger ab, lädt er über den Hauptserver neu. Auf eine laufende Vorschau im Browser wartet der PC nicht.
- **Fällt der Hauptserver wieder aus**, springt der PC wie sonst ein. Die Downloads von gemerkten Geräten laufen weiter, und auch der alte Code geht wieder.
- **Eine ältere App** auf dem Gerät kann nach der Rückkehr zu früh auflegen. Dann bricht der Download ab wie bisher.

Abgleich und Mitlesen im Browser enden dagegen sofort.

Was der Hauptserver schon erlaubt hat, geht dort auch nach dem Rauswerfen weiter. Hat ihm der Hauptserver nie zugestimmt, ist der Tempshare damit ganz vorbei.

Dafür öffnet das Gerät eine zweite Verbindung neben dem Abgleich, damit große Dateien ihn nicht aufhalten. Der Beitritt läuft wie oben, mit `purpose: "temp_share"` und ab Version 2. Danach folgt ein WebSocket mit denselben Nachrichten wie beim [Hauptserver](server.md#tempshare). Dazu kommt `closing`, wenn der PC nur noch zu Ende durchreicht. Die Seite des PCs steht in `ep-app`, `guest_shares.rs`, die des Geräts in `ep-sync`, `client/temp_share/temp_server.rs`.

### Über die Brücke online teilen

Hat nur die [Brücke](#über-ein-anderes-gerät-zum-hauptserver) Internet, können trotzdem Leute von außerhalb laden. Die Dateien gehen dann vom Originalgerät über PC und Brücke zum Hauptserver:

1. **Anbieten:** Neben dem Code für das lokale Netz steht „Online anbieten“ und wessen Gerät dabei hilft. Ohne diesen Klick erfährt dort niemand von dem Tempshare.
2. **Zustimmen:** Die Person an der Brücke sieht, wer teilen möchte, wie viele Dateien es sind und wie groß sie zusammen sind. Dateinamen sieht sie nicht. Sie entscheidet über jeden Tempshare einzeln.
3. **Teilen:** Nach dem Ja meldet das Originalgerät genau diesen Tempshare am Hauptserver an und zeigt den Code „Über das Internet“. Sein Recht zu teilen prüft der Hauptserver wie sonst auch.
4. **Beenden:** Die Person an der Brücke sieht, wie viel dafür schon übertragen wurde, und kann jeden Tempshare wieder beenden. Ab dann fließt davon nichts mehr über ihr Gerät. Nach einem Nein kann das Originalgerät noch einmal fragen.

- **Niemand unterwegs liest mit.** Die Verschlüsselung geht vom Originalgerät bis zum Hauptserver, wie beim Abgleich. PC und Brücke sehen nur, wie viel übertragen wird.
- **Der Abgleich geht vor.** Solange Änderungen über die Brücke laufen, hält sie Dateien an, höchstens eine Sekunde am Stück. Außerdem lässt sie nur wenig davon auf das Netz warten, damit sich keine Änderung dahinter anstellt.
- **Mit eigenem Internet** geht das Teilen ohne die Brücke weiter. Das Originalgerät versucht es alle 15 Sekunden.
- **Eine neue Brücke fragt neu.** Fällt sie aus und ein anderes Gerät übernimmt, entscheidet dort wieder die Person.
- **Hat der festgelegte PC selbst Internet**, geht das Teilen [ohne Nachfrage über ihn](#wenn-der-pc-selbst-internet-hat).

Die Zustimmung merkt sich `OnlineConsent` in `ep-core`, und nur die Brücke selbst entscheidet danach. Der PC gibt Wünsche und Antworten weiter und öffnet dafür eigene Leitungen, siehe `ep-app`, `bridge.rs`. Den Vorrang regelt `traffic.rs`. Das alles gibt es ab Version 3 des Beitritts. Ältere Apps gleichen weiter ab, können aber so nicht teilen.

## Grenzen

- Über die Brücke geht es nur mit HTTPS und unter einer Adresse, die auch die Brücke kennt. Mit einem einzelnen Hauptserver müssen sich deshalb alle unter derselben Adresse angemeldet haben.
- Fehlt der festgelegte PC, gibt es zwischen den Geräten keinen Abgleich ohne Hauptserver. Über mehrere Geräte hintereinander geht es auch nicht.
- Wie groß ein Tempshare ist, sagt das Originalgerät. Jeder Download kostet die Brücke so viel, auch mehrere vom selben Empfänger. Verlässlich ist nur die Anzeige, wie viel schon übertragen wurde.
- Nimmt die Person an der Brücke einen Tempshare zurück, verbindet sich das Originalgerät neu. Laufende Downloads seiner anderen Tempshares stocken dabei kurz oder brechen ab.
- Den Vorrang des Abgleichs kennt nur die Brücke. Was der Hauptserver oder ein Router im Netz warten lässt, kann sie nicht beeinflussen.
- Browser kommen nur über den festgelegten PC zum Hauptserver, wenn er selbst Internet hat und das Gerät dafür [eingestellt](#browser-ohne-internet) ist. Bekommt der PC im Netz eine neue Adresse, muss man sie dort neu eintragen. Eine feste Adresse im Router verhindert das.
- Neu über Keycloak anmelden geht im Browser so nur, wenn Keycloak alles unter der Adresse ausliefert, die beim Hauptserver eingestellt ist, und nur über HTTPS. Leitet es zu einem weiteren Anbieter weiter, etwa zu einem Firmenkonto, muss das Gerät diesen selbst erreichen. Wer schon angemeldet ist, merkt davon nichts.
- Wer am PC oder an der Brücke mitliest, sieht nicht den Inhalt, aber wann wie viel übertragen wird.
- macOS fragt nach dem Zugriff auf das lokale Netz, sobald die App den PC zum ersten Mal sucht. Das ist jetzt schon vor dem ersten Ausfall.
- Stürzt der Hauptserver ab oder reißt das Kabel, merkt es ein Gerät manchmal erst nach 50 Sekunden Stille. Die 30 Sekunden beginnen danach.
- Die Suche braucht ein Netz, das sie durchlässt. Gäste-WLAN, Firewall und die Rückfragen von macOS und Windows beschreibt der [Bericht zur Suche](versuche/netzsuche.md#wenn-die-suche-gesperrt-ist). Von Hand eingeben lässt sich eine Adresse noch nicht.
- Die App muss auf dem PC laufen und angemeldet sein.
- Eine neue Datei bringt nur das Gerät ihres Verfassers zum Hauptserver. Geht es vorher verloren, kommt sie dort nie an, und was andere an ihr geändert haben, wartet weiter. Herunterladen lässt sie sich, solange der PC sie hat.
- Wer im lokalen Netz mitliest, sieht auch, was jemand über einen Link lädt. Zwischen Gerät und PC ist die Übertragung verschlüsselt, vom PC zu einem Browser nicht. Lädt der Empfänger mit der [Desktop-App](ARCHITEKTUR.md#tempshare), ist auch dieser Teil verschlüsselt.
- Wer im lokalen Netz mitliest, sieht auch, was ein Browser sieht, und könnte mit dessen Cookie selbst lesen. Ändern kann er nichts. In einem fremden Netz lässt man besser niemanden im Browser herein.
- Die Firewall des PCs muss Verbindungen auf den Ports 8480, 8481 und 8482 zulassen. Windows und macOS fragen beim ersten Mal danach.
- Der PC selbst hat die festgelegten Projekte gespeichert, auch für Änderungen von Leuten, die sie nicht lesen dürfen. Leg nur einen PC fest, dessen Nutzer sie sehen darf.
- Ein PC mit einer App von vor den Rechten je Projekt kennt diese im Ausweis nicht. Für ihn stehen darin nur die Rechte, die in allen bereitgestellten Projekten gelten. Er zeigt also nie zu viel, aber vielleicht zu wenig.
- Ein Ausweis von vor der Trennung von Lesen und Schreiben enthält kein Recht zu lesen. Das Gerät muss sich nach dem Update einmal mit dem Hauptserver verbinden, dann bekommt es von selbst einen neuen.
- Die Geräte vertrauen dem PC, dass er fremde Änderungen geprüft hat. Ein manipulierter PC könnte ihnen falsche zeigen, bis der Hauptserver zurück ist. Zum Hauptserver kommen sie nicht, denn dorthin schickt jedes Gerät nur Eigenes.
- Ein ausgestellter Ausweis lässt sich nicht zurückrufen. Sperrt ein Admin ein Konto oder nimmt ein Recht weg, erfährt ein Gerät ohne Verbindung davon nichts, höchstens 14 Tage lang. Der lokale Admin kann es am temporären Server trotzdem ablehnen, und endgültig prüft der Hauptserver jede Änderung selbst.
- Ein Gerät kann auch einen älteren Ausweis zeigen, solange er noch gilt. Der PC merkt das nicht.
- Gerät und PC müssen demselben Hauptserver vertrauen. Kommt ein ganz neuer Hauptserver dazu und hat nur eines von beiden dessen Serverliste, erkennt der PC einen Ausweis von ihm nicht an, bis auch das andere wieder verbunden war.
- Der PC bearbeitet höchstens 64 Verbindungen ohne geprüften Ausweis und 256 wartende Geräte gleichzeitig. Wer das lokale Netz mit Verbindungen überflutet, kann den Beitritt aufhalten, kommt aber nicht herein.
- Wer die Uhr des PCs zurückstellt, verlängert dort abgelaufene Ausweise.
- Der PC kann nur weitergeben, was sein eigenes Konto sehen darf.
