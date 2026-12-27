# Protokoll zwischen audioMONASTRY und MONK Interface (Version 1)

WebSocket auf `ws://127.0.0.1:47040/`, nur vom selben Rechner erreichbar. Erlaubt sind lokale Adressen, `audiomonastry.de` und im Fenster freigegebene Adressen. Eine App belegt die Karte zurzeit; weitere bekommen `error`.

## App → Karte

| Nachricht | Inhalt |
|---|---|
| `open` | `version: 1`, `channels` (12/16/24/32), `sampleRate`, optional `room` |
| `room` | `room` – Raum geändert, gleiche Kanalzahl |
| Audio (binär) | Kopf + Samples, siehe unten |

`room`: `{widthM, depthM, listener: {x, y}, speakers: [{id, x, y} | null, …]}`. Der Listenplatz ist der Ausgang, `null` heißt nicht belegt. Meter, Ursprung in der Raummitte, +y vorne.

Audioblock, alles Little Endian: vier `u32` – Kennung `0x314B4E4D` („MNK1“), Kanäle, Frames (höchstens 8192), laufende Nummer – danach `f32`-Samples, Kanal für Kanal. Eine Lücke in der Nummer wird als verlorenes Audio gezählt.

## Karte → App

| Nachricht | Inhalt |
|---|---|
| `hello` | Fähigkeiten, `simulated: true` |
| `opened` | Karte ist bereit: `channels`, `sampleRate`, `blockFrames`, `bus`. Erst jetzt Audio senden |
| `meter` | rund 25-mal je Sekunde: `peak[]`, `rms[]`, `active[]`, `clipped[]` je Ausgang; `underruns`, `dropped` seit der letzten Meldung; `latencyMs` |
| `device-lost` | `reason` – abgezogen, umgestellt oder beendet; Verbindung schließt |
| `error` | `reason`; Verbindung schließt |

Die Messwerte entstehen am Ausgang der Karte, nicht aus den empfangenen Daten. `active` gilt ab −72 dBFS.
