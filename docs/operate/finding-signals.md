---
title: Finding signals
description: Scanner, Signal identifier, Spectrum monitor, Signal hunt, and Signal survey.
---

## Scan

**Scanner** steps one channel across targets. Wire `Scanner control → channel control` and `Device iq → Scanner iq`. On Auto, the Device follows; on Manual, out-of-window targets are skipped.

```patch
[source] Device : Radio
[tool] Scanner : Ranges & hold
[channel] NFM : Scanned channel
[output] Speaker
[output] Decoder log : Group by Frequency

Device --iq--> Scanner
Device --iq--> NFM
Scanner --control--> NFM
NFM --audio--> Speaker
NFM --events--> Decoder log
```

- **Find:** **Listed** (hold first busy until 1.5 s quiet), **Strongest**, or **All** (visit every busy frequency once for **Hold**).
- **Busy:** signal ≥ **Over noise** (default 12 dB) across channel bandwidth. **Band** scans regional channel rasters (DAB, PMR446, etc.).
- **Channels:** add your own frequencies, one or many at once. **Bookmark group** copies a group into the list; later bookmark changes do not follow.
- **Live:** when all targets fit in the Device window, stepping stops. Every target is measured on every frame and only the decoder retunes (**Heard** lists recent busy frequencies; click to hold until 10 s quiet).
- **Stepping:** wider plans split into minimal passband windows. Each step flushes stale samples, measures one frame, and re-checks before holding. **Round** tracks one full pass.
- **Skip** adds to **Lockouts**; **Priority** checks every 2 s. **Firmware sweep** (supported radios) pauses other channels and is blocked during IQ recording or export.

## Identify a signal

Add **Utility → Signal identifier** (up to 192 kHz span, default 1 s interval, 8 dB threshold). Reports modulation, bandwidth, SNR, symbol rate, deviation, burst timing, and candidate protocols (`confirmed` means frame sync or decoder match). Cannot separate sub-noise spread spectrum or dense FT8 bands.

<figure>
  <img src="/docs/screens/ident-dark.png" alt="Signal identifier showing waveform measurements and candidate protocols" loading="lazy" />
</figure>

## Monitor a band

Wire `Device iq → Spectrum monitor → Decoder log` to detect and decode active signals across the Device span automatically.

- Filter by **Protocols**, **Start**/**Stop** sub-band, **Min** confidence (default 70%), and **Unidentified signals**.
- Attaches 8 kHz WAV clips (24 h in Decoder log, or permanent via [Record each call](recording.md#record-each-call)).
- Limits: 32 concurrent signals, 3 decoders per signal, 2 s IQ buffer; no video or images.

## Hunt a transmitter

Wire `Signal hunt control → channel control` and `Device iq → Signal hunt iq` for fast RSSI readout and optional Geiger **Clicks**.

### Sweep for a bearing

Wire a paired [phone](phones.md) GPS to `position`, set antenna **Mount** offset, click **Sweep**, and turn 360°. **Sweep** or **Mark** emits a bearing on `events` for [Triangulation](direction-finding.md#triangulate).

## Survey an area

Wire `Device iq` and `GPS position` to **Signal survey**, set **Offset** and **Width**, start, and **Export CSV**. Averages peak dBFS into ~10 m cells in RAM (max 5,000 cells, cleared on restart). Pause before changing gain or antenna.
