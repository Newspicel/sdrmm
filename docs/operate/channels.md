---
title: Channels and audio
description: Tuning, Auto vs Manual Devices, squelch, IF filter, Audio FX, and speaker output.
---

Wire `Device iq` into any channel from **+ Add** ([Decoders](decoders.md), [Modes](../modes.md)). Click a channel to view its baseband spectrum, constellation, and eye diagram. Right-click → **Replace with...** switches mode while keeping frequency and squelch (`m` / `M` cycles NFM, WFM, AM, SSB).

## Tuning

Dial digits accept scroll, arrow keys, or typed frequencies (MHz default; append `Hz`, `kHz`, or `GHz`). Drag markers on **Scope** or use [keyboard shortcuts](../reference/keyboard.md).

### Auto and manual

- **Auto (default):** Device centers its span to cover the most wired channels, and an armed Transmitter, while avoiding its DC spike (`2/3` shows covered channels).
- **Manual:** tuning the Device directly locks it; channels outside its span wait. Click the radar icon to return to Auto.
- **Multiple radios:** wire one channel to several Devices so Auto splits channels across them. Scanners, hunts, recordings, and IQ exports pin their channel to one radio until stopped.

### Sample rate

SDRmm resamples Device IQ automatically. Matching a decoder's native rate avoids resampling (ADS-B `2.4 MS/s`, DAB/GNSS `2.048 MS/s`, ATV `16 MS/s`).

## Squelch

- **Off** (far left), **Manual** (slider), or **Auto** (**Margin** 2–40 dB above noise floor; holds steady while open). Analog channels emit call events only with squelch on.
- **NFM Tone:** **Detect** (show CTCSS/DCS), **CTCSS**, or **DCS** mute. **Scrambler** inverts voice (1.5–4.5 kHz or **Auto**); **Compander** applies 2:1 expansion.

## IF filter and blanker

- **Blanker:** removes short impulse spikes from IQ before filtering.
- **IF filter:** shapes IQ before demodulation to block adjacent stations. **Edges** trim each side independently; **Notches** pin to RF frequencies and stay put when you retune.

## Audio FX

Every node with an `audio` output (decoder, trunk, microphone, audio file, voice chat) includes **Audio FX** in its inspector (**FX** lights in the header). Voice encoders run the same chain on input. Stages run in order:

| Stage | Effect |
|---|---|
| De-click | Removes clicks |
| Passband / Notches | Band-limits audio; cuts up to 4 tones |
| Peak | Boosts one tone up to +24 dB (useful for CW) |
| Auto notch | Tracks and cancels steady tones |
| Denoise | **Spectral** (lightweight, up to 20 dB) or **DPDFNet** (8 kHz neural speech model downloaded on demand: `2` light, `8` strong; off for music/CW/data) |
| Compressor | Evens one talker out: holds back what rises over the threshold, by the ratio |
| AGC | Slow / Med / Fast volume leveling (AM/SSB level themselves) |

A chain that gives gain (Peak, AGC) ends in a limiter, so what leaves it still fits in a sample. A kept call clip passes the chain of the node that keeps it, so clip and transcript carry what the operator hears.

## Speaker output

Pick an output under **Out** (in browsers, click **Show device names** once). **Server** plays on the server's audio card (in Docker, pass `--device /dev/snd --group-add audio`). For external apps, route Speaker to a virtual cable: **Linux** `pactl load-module module-null-sink sink_name=js8` (`js8.monitor`), **Windows** VB-Cable, **macOS** BlackHole.
