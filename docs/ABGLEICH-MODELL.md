# Modell des Abgleichs

Das Paket `crates/ep-sync-model` prüft mit [Stateright](https://www.stateright.rs) den geplanten Ablauf beim Abgleich, bevor er gebaut wird (Issue #12). Der echte Abgleich steht in [ABGLEICH.md](ABGLEICH.md) und muss zu den Regeln unten passen.

## Ergebnis

Mit drei Geräten, je einer Änderung, einem temporären Server und einem Hauptserver wurden alle 1.317.006 erreichbaren Zustände des Modells durchsucht. In keinem davon geht eine Änderung verloren.

Das ist kein Beweis für beliebig viele Geräte oder Änderungen und sagt nichts über Fehler im späteren Programm. Es gilt nur für dieses Modell in dieser Größe.

Ein zweites Modell prüft den Ablauf mit zwei Hauptservern, siehe [unten](#zwei-hauptserver).

## Regeln des Ablaufs

1. Ein Gerät speichert eine Änderung zuerst dauerhaft im Postausgang und sendet sie danach.
2. Nur die Bestätigung des Hauptservers entfernt sie aus dem Postausgang. Sie darf direkt kommen oder vom temporären Server weitergereicht werden.
3. Der temporäre Server bestätigt nur vorläufig. Das Gerät merkt sich das höchstens bis zum nächsten Verbinden oder Neustart und bietet dann alles aus dem Postausgang erneut an. Sonst bliebe eine Änderung liegen, wenn der temporäre Server seine Daten verliert.
4. Der Hauptserver speichert dauerhaft, bevor er bestätigt.
5. Der Hauptserver erkennt eine Änderung an ihrer Kennung. Kommt sie noch einmal, speichert er sie nicht erneut, bestätigt sie aber wieder.

## Was geprüft wird

In jedem erreichbaren Zustand gilt:

- Jede Änderung liegt im Postausgang ihres Geräts oder am Hauptserver.
- Der Hauptserver speichert keine Änderung doppelt.
- Bleiben weitere Störungen aus und verbinden sich die Geräte neu, kommt alles am Hauptserver an und die Postausgänge werden leer. Das wird für zwei Wege geprüft: direkt und nur über den temporären Server.

Außerdem stellt die Prüfung sicher, dass der gefährliche Fall im Modell wirklich vorkommt: Der temporäre Server verliert eine Änderung, die er schon vorläufig bestätigt hat.

Zwei absichtlich falsche Varianten werden als Fehler gefunden:

| Variante | Folge |
| --- | --- |
| Löschen schon nach der Bestätigung des temporären Servers | Fällt er danach aus und verliert seine Daten, ist die Änderung überall weg. |
| Hauptserver erkennt Wiederholungen nicht | Eine Änderung wird doppelt gespeichert. |

## Störungen im Modell

- **Verlorene Nachrichten:** Jede Nachricht kann beliebig lange ausbleiben oder nie ankommen.
- **Doppelte, verspätete und vertauschte Nachrichten:** Jede Nachricht kann beliebig oft, beliebig spät und in beliebiger Reihenfolge ankommen.
- **Ausfall des temporären Servers:** jederzeit und beliebig oft, mit oder ohne Verlust aller seiner Daten.
- **Neustart eines Geräts:** jederzeit und beliebig oft. Der Postausgang bleibt, die vorläufigen Bestätigungen sind weg.

Eine verlorene Nachricht bleibt im großen Modell als „nie angekommen“ im Zustand stehen, weil es sonst zu viele Zustände wären. Ein Test vergleicht das für zwei Geräte mit einer Fassung, in der verlorene Nachrichten verschwinden. Geräte und Server erreichen in beiden genau dieselben Zustände.

## Grenzen

Nicht im Modell enthalten:

- Mehr als drei Geräte. Mehrere Änderungen auf einem Gerät sind nur mit einem Gerät und zwei Änderungen geprüft (15.138 Zustände).
- Mehr als ein temporärer Server. Die [Weiterleitung über andere Geräte](TEMPORAERER-SERVER.md#über-ein-anderes-gerät-zum-hauptserver) ändert am Ablauf nichts, denn jedes Gerät spricht darüber selbst mit dem Hauptserver. Geprüft ist sie nur mit Tests.
- Verlust oder Defekt eines Geräts oder des Hauptservers. Beide behalten in diesem Modell, was sie dauerhaft gespeichert haben. Dagegen helfen Backups (#20) und der zweite Hauptserver. Wie nach dem Einspielen eines Backups alles zurückkommt, steht in [ABGLEICH.md](ABGLEICH.md#nach-dem-einspielen-eines-backups) und ist nur getestet, nicht im Modell geprüft.
- Ein Hauptserver, der zwischen Speichern und Bestätigen abstürzt. Speichern und Bestätigen sind im Modell ein Schritt. Eine Bestätigung, die danach verloren geht, ist enthalten.
- Verteilen von Änderungen an andere Geräte, Konflikte, Rechte und abgelehnte Änderungen. Gebaut ist es so: Eine unterschriebene, endgültige Ablehnung des Hauptservers nimmt die Änderung aus dem Postausgang. Sie bleibt mit dem Grund auf dem Gerät sichtbar.
- Gefälschte oder beschädigte Nachrichten. Reicht der temporäre Server Bestätigungen weiter, muss das Gerät prüfen können, dass sie wirklich vom Hauptserver stammen.

Stateright unterscheidet Zustände an einer 64-Bit-Prüfsumme. Dass zwei verschiedene Zustände dieselbe haben und einer deshalb übersprungen wird, ist bei dieser Anzahl sehr unwahrscheinlich, aber nicht ausgeschlossen.

## Zwei Hauptserver

Das Modul `two_main_servers` prüft den Ablauf aus [ARCHITEKTUR.md](ARCHITEKTUR.md#zwei-hauptserver) (Issue #78): weiterleiten, vorläufig bestätigen, übertragen, tauschen, befördern und zurückkehren.

Alle erreichbaren Zustände wurden in zwei Größen durchsucht, beide mit zwei Hauptservern und einem Wechsel der Rollen:

| Geräte | Änderungen je Gerät | Zustände |
| --- | --- | --- |
| 2 | 1 | 647.148 |
| 1 | 2 | 327.044 |

In keinem Zustand ist eine Regel verletzt. Auch das ist kein Beweis für andere Größen oder das spätere Programm.

### Was der Bau beachten muss

Der Ablauf hält nur mit diesen Regeln.

1. **Behalten bis zur Übertragung:** Ein Gerät vergisst eine bestätigte Änderung erst, wenn sie auf beiden Servern liegt. Eine feste Frist wie 30 Tage reicht allein nicht: War Server 2 länger nicht verbunden und geht Server 1 dann verloren, ist die Änderung überall weg.
2. **Nach einem Wechsel erneut anbieten:** Erfährt ein Gerät von einer neueren Serverliste, legt es alle noch behaltenen Änderungen zurück in den Postausgang. Dem neuen Server 1 können sie fehlen.
3. **Alte Bestätigungen zählen nicht:** Jede endgültige Bestätigung nennt die Nummer ihrer Serverliste (`term`). Kennt das Gerät eine neuere Liste, ignoriert es die Bestätigung. Sonst bliebe die Änderung liegen und käme nie beim neuen Server 1 an.
4. **Tausch erst nach dem Abgleich:** Server 1 gibt beim geplanten Tausch nur ab, wenn Server 2 alles hat, und bestätigt ab diesem Moment nichts mehr endgültig.
5. **Ein verlorener Server kommt leer zurück:** Ohne seine Daten ist er nie wieder von selbst Server 1. Er wird als neuer Server 2 verbunden.

### Was geprüft wird

- Jede Änderung liegt auf ihrem Gerät oder am gültigen Server 1. Gültig ist der Server 1 aus der neuesten Serverliste. Ist er endgültig verloren und noch niemand befördert, gibt es keinen. Dann zählt Server 2, denn nur er kann es werden.
- Je Serverliste bestätigt nur ein Server endgültig.
- Bleiben weitere Störungen aus, liegt am Ende alles auf beiden Servern und die Postausgänge sind leer. Das wird für zwei Wege geprüft: Die Geräte erreichen nur den einen oder nur den anderen Server. Ist Server 1 verloren, gehören Beförderung und Ersatz dazu.

Diese Fälle kommen im Modell nachweislich vor: Server 1 geht mit einer bestätigten Änderung verloren, die Server 2 fehlt. Der alte Server 1 hat etwas, das dem neuen fehlt. Kein Gerät hat eine Kopie mehr. Nach einem Wechsel stimmen beide Server überein.

Fünf absichtlich falsche Varianten werden als Fehler gefunden:

| Variante | Folge |
| --- | --- |
| Server 2 bestätigt endgültig | Zwei Server bestätigen mit derselben Serverliste. |
| Der alte Server 1 bestätigt weiter, obwohl er die neue Liste kennt | Zwei Server bestätigen mit derselben Serverliste. |
| Geräte vergessen vor der Übertragung | Geht Server 1 verloren, ist die Änderung überall weg. |
| Geräte bieten nach einem Wechsel nichts erneut an | Die Änderung erreicht den neuen Server 1 nicht. |
| Geräte nehmen alte Bestätigungen an | Die Änderung erreicht den neuen Server 1 nicht. |

### Störungen im Modell

- **Gestörte Leitungen:** Jede Nachricht kann beliebig lange ausbleiben, nie, mehrfach oder vertauscht ankommen. Damit ist jede Trennung enthalten, auch die zwischen beiden Servern, während Geräte einen oder beide erreichen. Auch ein Neustart ohne Datenverlust sieht für die anderen so aus.
- **Verlust von Server A:** jederzeit und auch nach seinem Ersatz noch einmal, mit allen Daten.
- **Beförderung:** jederzeit, auch wenn Server 1 noch läuft und weiter bestätigt. Er kehrt danach mit oder ohne seine Daten zurück.

### Grenzen

- Mehr als ein Wechsel der Rollen. Die Nummer der Serverliste steigt im Modell nur einmal, und beide Wege (Tausch und Beförderung) führen zur selben Liste.
- Verlust der Daten von Server B und Verlust beider Server.
- Der temporäre Server zusammen mit zwei Hauptservern. Er ist nur im ersten Modell enthalten.
- Verlust eines Geräts. Eine Änderung, die nur dort liegt, ist dann weg.
- Das Übertragen von Konten, Rechten und Dateien sowie gefälschte Listen und Bestätigungen.
- Woher ein Gerät weiß, dass beide Server eine Änderung haben. Im Modell weiß es das einfach, im Programm muss Server 1 es melden. Dasselbe gilt für Server 1 vor einem Tausch.

## Selbst ausführen

```sh
cargo test -p ep-sync-model
```
