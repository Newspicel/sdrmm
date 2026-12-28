---
title: Recording and playback
description: Record IQ with pre-roll, channel baseband, audio, per-call WAVs, schedules, arrays, and SigMF playback.
---

| Node | Records | Input | Format |
|---|---|---|---|
| Recorder | Full Device IQ (+ pre-roll) or per-channel baseband | Device `iq` or Channel `baseband` | SigMF (`.sigmf-data` + `.sigmf-meta`) |
| Audio recorder | Post-squelch/FX audio (**Skip silence** optional) | Channel `audio` | 48 kHz 16-bit WAV |
| Event output (Recordings) | One WAV per call | Channel `events` | 8 kHz 16-bit WAV |

**Record** state persists with the workspace across browser closes and restarts. Clean shutdown finalizes open files; a take a crash cut off is recovered seconds after the next start. An audio take that reaches 4 GB goes on in a new file.

```patch
[tool] Schedule : Time windows
[source] Device : Radio
[source] GPS position : Coordinates
[output] Recorder : SigMF + pre-roll

Schedule --control--> Device
Schedule --control--> Recorder
Device --iq--> Recorder
GPS position --position--> Recorder
```

## Record IQ, schedules, and pre-roll

- **IQ:** wire `Device iq` (and optional `GPS position`) to **Recorder**. Sample rate locks while recording; drops or restarts open a new SigMF segment.
- **Channels:** wire one or more Channel `baseband` outputs to **Recorder** instead; each writes its own SigMF pair. A Recorder takes either a radio or channels, not both; pre-roll applies to radio IQ only.
- **Schedules and passes:** wire `Schedule` or [Satellite](position-satellites.md#satellites) `control` to Recorder `control` (and Device `control` to sleep hardware between windows), then arm **Record**.
- **Pre-roll:** enable **Pre-roll** (1–120 s, `seconds × rate × 8` bytes, max 1 GiB each and a quarter of the RAM in all) to buffer recent IQ in RAM and prepend it when recording starts.

## Record each call

Wire `events` and `audio` to **Event output → Recordings** (add **Event filter** ahead to filter calls). Writes `YYYYMMDDTHHMMSSZ_<MODE>_<FREQ>.wav` per digital call or analog squelch opening (merges gaps < 1.5 s, splits > 10 min; analog needs squelch on; encrypted calls stay silent). Works with [Spectrum monitor](finding-signals.md#monitor-a-band).

## Record an array

Press **Rec** on an [Array](arrays.md) to save all lanes into one `.sigmf-collection` with geometry, tier, and noise windows. Press **Calibrate** while recording so playback calibrates cleanly.

## Play a recording

Open from **Library → Recordings → Open as source** or **Device → Recording**. Plays IQ (and recorded GPS on `position`) with seek. A recording that was retuned keeps its first frequency on the dial, while channels and arrays follow **Recorded center**. An array drops a moment around each retune and may calibrate again. **Upload SigMF** accepts `.sigmf` archives or meta/data pairs up to 16 GiB.

### Play a sound file

**Audio file** plays a WAV from the audio library into a Speaker or Encoder, once or on **Loop**. Its upload button adds WAV, MP3 and FLAC files.

### Play an array recording

Opening a collection exposes `iq`–`iqN`. Click **Make array**, match geometry, wire GPS, and attach processors. Calibration replays from recorded noise windows.

## Storage and export

Edit names, tags, and notes in **Library → Recordings** (saved in SigMF metadata). Download as `.sigmf` or stereo float `.wav` (not for array collections). Default path: `<data>/sdrmm/recordings` (`audio/` for WAVs; override with `--recordings-dir`; `/data/recordings` in Docker).
