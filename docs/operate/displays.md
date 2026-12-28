---
title: Displays and logs
description: Scope, Readout, Decoder log, Map, Video, Export, Event filter, and Transcriber.
---

```patch
[source] Device : Radio
[channel] ADS-B : 1090 MHz
[output] Scope : Spectrum & waterfall
[output] Readout : Live table
[tool] Event filter : Keep / Drop
[output] Map : Tracks & globe
[output] Decoder log : History & clips

Device --iq--> Scope
Device --iq--> ADS-B
ADS-B --events--> Readout
ADS-B --events--> Event filter
Event filter --events--> Map
Event filter --events--> Decoder log
```

<div class="shots">
  <figure>
    <img src="/docs/screens/spectrum-dark.png" alt="Scope spectrum and waterfall with tuned channel marker" loading="lazy" />
    <figcaption><strong>Scope</strong></figcaption>
  </figure>
  <figure>
    <img src="/docs/screens/adsb-dark.png" alt="Map with ADS-B aircraft tracks and decoder log" loading="lazy" />
    <figcaption><strong>Map and Decoder log</strong></figcaption>
  </figure>
</div>

## Output nodes

| Node | Input | Behavior |
|---|---|---|
| **Scope** | `iq` | Waterfall (WebGL2, or the CPU where there is no GPU), draggable channel markers, band-plan ruler, IF passband/notch overlay |
| **Readout** | `events` | Live state tables (RDS, aircraft, vessels, LoRa, DAB slideshows) |
| **Decoder log** | `events` | Persistent history grouped by **List**, **Frequency**, or **Station**; plays 8 kHz call clips (kept 24 h) and downloads files (DAB MOT, GOES EMWIN). Contacts stay until cleared |
| **Map** | `events`, `position` | Live tracks, sonde landing forecasts, satellite footprints. Bottom-left gear picks map style, 3D **Globe**, or custom XYZ / MapLibre URL |
| **Video** | `video` | Live ATV/DVB video (wire `audio` to Speaker) and still gallery (SSTV, WEFAX, satellites, Wenet; PNGs kept 24 h, max 512 / 256 MB) |
| **Export** | `events` | On-demand CSV, JSON or ADIF download (for continuous sinks, see [Network export](network-export.md)) |

## Event filter

Insert between a decoder and any `events` sink. All active rules must match (**Keep** passes; **Drop** hides). Rules that do not apply to an event kind are ignored. Chain filters to combine rules (e.g. Keep POCSAG → Drop `TEST`). Applies to new events only.

## Transcriber

Insert between call events (Channel with squelch, Trunk, or Spectrum monitor) and an `events` sink. Attaches transcribed text to each call clip. Decoder log displays and searches it; Event filter **Contains** matches it. Download the model once on the node (1.3 GB).

| Model | Languages |
|---|---|
| Parakeet v3 | 25 European languages with punctuation |
| Parakeet v3 ATC | Air traffic control English |

Runs on server CPU (~20× real time on 8 cores). Beyond 32 queued clips, calls pass through without text and increment **Dropped**.
