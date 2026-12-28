# virtual-spatialMONK – MONK Interface

Eine virtuelle Soundkarte für Linux, um **audioMONASTRY** und **spatialMONK** ohne teure Hardware zu testen. Das Programm zeigt den Raum mit allen Lautsprechern: **grün = hier kommt Ton an, farblos = still.** Dieselben Messwerte gehen zurück an audioMONASTRY, damit die Anzeige dort übereinstimmt.

![MONK Interface mit 24 Ausgängen](docs/monk-interface.png)

| | |
|---|---|
| Ausgänge | 12, 16, 24 oder 32 (nur diese vier, ohne Subwoofer) |
| Abtastrate | 44,1 · 48 · 88,2 · 96 · 176,4 · 192 kHz |
| Bittiefe | 16, 24, 32 Bit |
| Anschluss-Profil | USB oder PCIe (andere Puffergrößen, kein echter Bus) |
| Testen | Testton reihum, Aufnahme aller Ausgänge als eine WAV-Datei |
| Fehler simulieren | Gerät abgezogen, Aussetzer, ungenauer Takt |

## Installieren (Linux Mint 22 oder neuer)

1. Die Datei `monk-interface_…_amd64.deb` doppelt anklicken und **Paket installieren** wählen.
   Oder im Terminal: `sudo apt install ./monk-interface_*_amd64.deb`
2. Im Startmenü **MONK Interface** öffnen.

Entfernen: `sudo apt purge monk-interface`

## Mit audioMONASTRY benutzen

1. MONK Interface öffnen.
2. audioMONASTRY im Browser **auf demselben Rechner** öffnen (Chrome oder Chromium).
3. **Einstellungen** öffnen (Zahnrad) und bei **Ausgabe (Soundkarte)** „MONK Interface“ wählen. Der Eintrag erscheint nach wenigen Sekunden, solange MONK Interface läuft.
4. Musik starten. Das Fenster von MONK Interface zeigt, welcher Lautsprecher gerade spielt.
5. Zum Verteilen im Raum spatialMONK einschalten, eine Quelle auf **ON** stellen und bewegen. Ohne spatialMONK kommt alles aus dem vorderen Lautsprecher.

Zu hören ist der Ton weiter über Kopfhörer oder Boxen wie bisher.

audioMONASTRY bestimmt Kanalzahl, Abtastrate und Raum, die Karte stellt sich darauf ein. Fragt der Browser nach Zugriff auf Geräte im lokalen Netzwerk, bitte erlauben. Läuft audioMONASTRY unter einer anderen Adresse als `audiomonastry.de` oder `localhost`, fragt MONK Interface einmal nach.

## Mit anderen Programmen benutzen

- **Normale Programme:** in den Klangeinstellungen „MONK Interface“ als Ausgabe wählen. Stereo landet auf Ausgang 1 und 2.
- **Profi-Programme über ALSA:** Gerät `hw:MONK,0`. Kanalzahl, Rate und Bittiefe müssen genau der Einstellung im Fenster entsprechen, sonst lehnt die Karte ab. In `aplay -l` steht zusätzlich „Loopback“, weil der Treiber `snd-aloop` aus dem Linux-Kernel benutzt wird.

## Prüfen

```
monk-interface pruefen           alle vier Modi, jeder Ausgang einzeln
monk-interface pruefen --alle    zusätzlich mit allen Abtastraten
monk-interface pruefen --dauer 600 --modus 32 --rate 192000    Dauerlauf
monk-interface demo              Klang wandert durch den Raum
monk-interface --hilfe           alle Optionen
```

Das Fenster muss dabei offen sein.

## Was der Test beweist – und was nicht

Bewiesen wird: Jeder Kanal kommt am richtigen Ausgang an, mit richtigem Pegel und ohne Aussetzer, und die Bewegung im Raum stimmt.

Nicht bewiesen wird: wie es im Raum klingt, wie sich echte Kabel, Verstärker und Lautsprecher verhalten und wie eine bestimmte echte Soundkarte getaktet ist.

## Entwickeln

Paket bauen: `packaging/build-deb.sh` (Voraussetzungen stehen in der Datei). Tests: `cargo test`. Protokoll: [docs/PROTOKOLL.md](docs/PROTOKOLL.md).

Die Räume in `assets/layouts.json` stammen aus audioMONASTRY (führende Quelle) und werden nie von Hand geändert:
`tsx tools/generate-layouts.mts <Pfad zu audioMONASTRY> [--check]`
