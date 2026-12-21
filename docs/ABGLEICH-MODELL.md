# Modell des Abgleichs

Das Paket `crates/ep-sync-model` prüft mit [Stateright](https://www.stateright.rs) den geplanten Ablauf beim Abgleich, bevor er gebaut wird (Issue #12). Der echte Abgleich (#19) muss zu den Regeln unten passen.

## Ergebnis

Mit drei Geräten, je einer Änderung, einem temporären Server und einem Hauptserver wurden alle 1.317.006 erreichbaren Zustände des Modells durchsucht. In keinem davon geht eine Änderung verloren.

Das ist kein Beweis für beliebig viele Geräte oder Änderungen und sagt nichts über Fehler im späteren Programm. Es gilt nur für dieses Modell in dieser Größe.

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
- Mehr als ein temporärer Server und die Weiterleitung über andere Geräte (#31).
- Verlust oder Defekt eines Geräts oder des Hauptservers. Beide behalten im Modell, was sie dauerhaft gespeichert haben. Dagegen helfen Backups (#20).
- Ein Hauptserver, der zwischen Speichern und Bestätigen abstürzt. Speichern und Bestätigen sind im Modell ein Schritt. Eine Bestätigung, die danach verloren geht, ist enthalten.
- Verteilen von Änderungen an andere Geräte, Konflikte, Rechte und abgelehnte Änderungen. Für abgelehnte Änderungen fehlt noch eine Regel, wann sie den Postausgang verlassen.
- Gefälschte oder beschädigte Nachrichten. Reicht der temporäre Server Bestätigungen weiter, muss das Gerät prüfen können, dass sie wirklich vom Hauptserver stammen.

Stateright unterscheidet Zustände an einer 64-Bit-Prüfsumme. Dass zwei verschiedene Zustände dieselbe haben und einer deshalb übersprungen wird, ist bei dieser Anzahl sehr unwahrscheinlich, aber nicht ausgeschlossen.

## Selbst ausführen

```sh
cargo test -p ep-sync-model
```
