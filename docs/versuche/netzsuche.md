# Versuch: Geräte im lokalen Netz finden und wiedererkennen

Stand: 21.12.2026, Issue #13, Paket `crates/ep-discovery`

## Kurzfassung

- Die Suche mit `mdns-sd` 0.23.1 findet ein Gerät in etwa einer Sekunde.
- Ein Adresswechsel wurde unter Linux nach rund drei Sekunden erkannt und erst nach der Schlüsselprüfung übernommen.
- Ein Gerät mit kopierter Kennung, aber falschem Schlüssel wird abgelehnt.
- Sperrt das Netz nur die Suche, hilft die direkte Eingabe einer Adresse. Trennt es alle Geräte voneinander, wie viele Gäste-WLANs, geht der temporäre Server dort nicht.
- **Offen:** Tests zwischen echten Geräten unter macOS und Windows, siehe [unten](#noch-offen).

## Ergebnisse

| Test | Linux | macOS | Windows |
| --- | --- | --- | --- |
| Suche auf einem Rechner | ja, 0,8 s | ja, 0,8 s | ja, 0,9 s |
| Kopierte Kennung mit falschem Schlüssel wird abgelehnt | ja | ja | ja |
| Suche zwischen zwei Geräten | ja, 1,1 s | offen | offen |
| Adresswechsel im Betrieb | ja, etwa 3 s | offen | offen |
| Gerät weg und wieder da | ja, bemerkt nach etwa 5 s | offen | offen |
| Suche gesperrt, Adresse direkt geprüft | ja | offen | offen |
| Ohne Netz: klare Meldung | ja | offen | offen |

Getestete Netze:

- **Zwei Geräte (Linux):** zwei getrennte Netzwerk-Namensräume auf einem Rechner, verbunden über einen virtuellen Switch. Jedes „Gerät“ hatte eine eigene Adresse. Das ist kein echtes WLAN.
- **Ein Rechner (alle Systeme):** virtuelle Rechner von GitHub mit Ubuntu 26.04, macOS 26 und Windows Server 2025. Meldung und Suche liefen auf demselben Rechner. Der Test läuft dort bei jedem Pull Request mit.

Unter macOS lief die bestätigte Verbindung über die interne Adresse des Rechners. Ob macOS die Suche in ein echtes WLAN lässt, zeigt dieser Test also nicht.

Jede Zeit ist eine einzelne Messung, kein Durchschnitt.

## So funktioniert es

1. Jedes Gerät hat ein festes Schlüsselpaar (Ed25519). Seine Kennung sind die ersten 128 Bit der SHA-256-Prüfsumme des öffentlichen Schlüssels. Kennung und Schlüssel lassen sich dadurch nicht trennen.
2. Das Gerät meldet Kennung und Port im Netz. Die Meldung ist nur ein Hinweis, denn jeder kann sie fälschen.
3. Wer das Gerät sucht, verbindet sich per TLS 1.3. Das Gerät zeigt seinen öffentlichen Schlüssel (RFC 7250, ohne Zertifikat) und unterschreibt genau diese Verbindung.
4. Nur wenn der Schlüssel zur Kennung passt und die Unterschrift stimmt, wird die Adresse übernommen.
5. Meldet sich dieselbe Kennung unter einer neuen Adresse, wird zuerst die alte geprüft. Antwortet das Gerät dort noch, bleibt es dabei. Eine fremde Meldung kann es also nicht weglocken.

Ein Angreifer kann die Verbindung höchstens weiterleiten oder stören. Mitlesen oder verändern kann er sie nicht.

### Was in der Meldung steht

- Kennung, Protokollversion, Port und Adressen
- der feste Dienstname `_eventplanner._tcp`
- ein Name wie `ep-0123456789abcdef`, der bei jedem Start neu ausgewürfelt wird

Personen-, Projekt- und Rechnernamen stehen nicht darin. Ein automatischer Test prüft das, und im mitgeschnittenen Netzverkehr kam der Rechnername nicht vor. Die Kennung selbst bleibt immer gleich. Wer im selben Netz mithört, kann ein Gerät daran wiedererkennen.

## Wenn die Suche gesperrt ist

Von außen sieht eine Sperre aus wie ein leeres Netz. Das Programm kann die beiden Fälle nicht unterscheiden und nennt deshalb die möglichen Ursachen. Nur wenn das Gerät selbst mit keinem Netz verbunden ist, sagt es das eindeutig.

| Ursache | Was passiert | Was hilft |
| --- | --- | --- |
| Gäste-WLAN mit Trennung der Geräte ([Beispiel Meraki](https://documentation.meraki.com/Wireless/Operate_and_Maintain/How_Tos/Firewall_and_Traffic_Shaping/Wireless_Client_Isolation)) | Geräte erreichen sich gar nicht, auch nicht über die Adresse. | Anderes WLAN, Kabel oder ein eigener Router |
| Netz sperrt nur Multicast | Die Suche findet nichts, eine direkte Verbindung klappt. Unter Linux nachgestellt. | Adresse von Hand eingeben, der Schlüssel wird trotzdem geprüft |
| Geräte in verschiedenen Teilnetzen | mDNS bleibt im eigenen Teilnetz. | Gleiches Netz oder Adresse von Hand |
| Windows-Firewall | Beim ersten Start fragt Windows nach. Wer ablehnt, erzeugt Sperrregeln. Ohne Adminrechte entstehen sie [unabhängig von der Antwort](https://learn.microsoft.com/windows/security/operating-system-security/network-security/windows-firewall/rules). | Der Installer legt die passende Regel an (#22) |
| macOS ab Version 15 | Das System fragt nach Zugriff auf das lokale Netz. Bei „Nein“ sind Suche und ausgehende Verbindungen gesperrt ([Apple TN3179](https://developer.apple.com/documentation/technotes/tn3179-understanding-local-network-privacy)). | Systemeinstellungen > Datenschutz & Sicherheit > Lokales Netzwerk |

Die Zeilen zu Gäste-WLAN, Windows-Firewall und macOS stammen aus den verlinkten Quellen und sind nicht selbst getestet.

## Hinweise für die App (#22 und #30)

- **macOS:** Die App braucht in ihrer `Info.plist` die Einträge `NSLocalNetworkUsageDescription` und `NSBonjourServices` mit `_eventplanner._tcp`. Laut Apple kann der erste Versuch scheitern, während die Frage noch offen ist. Die App muss es also erneut versuchen.
- **macOS im Terminal:** Programme aus dem Terminal dürfen laut Apple ohne Frage ins lokale Netz. Die Frage lässt sich deshalb erst mit einer richtigen App testen.
- **Gegenseitige Prüfung:** Hier prüft nur das suchende Gerät den Server. Die Gegenrichtung mit Token gehört zu #11 und #30.
- **Schlüssel:** Der Versuch speichert ihn in einer Datei. Unter Linux und macOS darf nur der eigene Nutzer sie lesen, unter Windows gelten die Rechte des Ordners. Die App sollte den Schlüsselspeicher des Systems nutzen.
- **Störungen:** Wer im selben Netz sehr viele falsche Meldungen schickt, kann die Suche verzögern. Pro Meldung werden höchstens acht Adressen geprüft.

## Grenzen des Versuchs

- Nur IPv4. Geräte ohne DHCP geben sich meist selbst eine IPv4-Adresse, das reicht für den Anfang.
- `mdns-sd` nennt sich selbst Beta. Es steckt vollständig in `src/mdns.rs` und lässt sich dort austauschen.

## Noch offen

Das gehört zu #60. Bitte mit zwei echten Geräten im selben WLAN testen, je einmal mit macOS und Windows:

1. Gerät A: `cargo run -p ep-discovery -- melden geraet.key`. Die Schlüsseldatei ist geheim und gehört nicht ins Repository.
2. Gerät B: `cargo run -p ep-discovery -- suchen`. Erwartet: Kennung von A mit „bestätigt“.
3. Gerät B: `cargo run -p ep-discovery -- folgen <Kennung>`. Dann bei A die Adresse ändern. Erwartet: „Adresse gewechselt“.
4. Dasselbe in einem Gäste-WLAN. Erwartet: „Kein Gerät gefunden“ mit den möglichen Ursachen.

Ergebnisse bitte ohne Netznamen und Adressen eintragen.
