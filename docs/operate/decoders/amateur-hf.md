---
title: Amateur and HF
description: Notes for FT8/FT4/WSPR/JT65/JT9, MSK144/Q65/FST4, JS8, PSK, APRS weather, BSS, and STANAG.
---

<figure>
  <img src="/docs/screens/ft8-dark.png" alt="FT8 decoded slots and messages" loading="lazy" />
  <figcaption>20 m FT8 slot decoding.</figcaption>
</figure>

## FT8, FT4 and WSPR

Slots time against server NTP clock (or playback time for recordings). Runs a second-pass search (like WSJT-X a7) for weak repeats of recently heard stations. **Time offset** reads as WSJT-X's DT: 0 when the first symbol sits 0.5 s in. FT4 keys 0.3 s in with a ramp first, so a WSJT-X or SDRmm FT4 signal reads about -0.15 s before audio latency. Wire `events` to [Propagation map](../propagation.md) for activity and MUF. To answer, see [FT8 / FT4 encoders](../transmit.md#ways-to-feed-a-transmitter).

**JT65 / JT9:** 1-minute slots; on shared dials raise **To** to `4000 Hz` to cover JT65 (< 2.5 kHz) and JT9 (> 2.5 kHz) together.

## MSK144, Q65 and FST4

- **MSK144:** 15 s meteor pings; **Audio** sets USB carrier (1500 Hz default) and **Tolerance** sets search width.
- **Q65:** match remote **Period** and **Submode** (A–E).
- **FST4 / FST4W:** match **Period** (FST4W ≥ 120 s). From 300 s, max span **From**–**To** is 1180 Hz (300 s), 580 Hz (900 s), 280 Hz (1800 s).

## JS8

Decodes Normal (15 s), Fast (10 s), Turbo (6 s) and Slow (30 s) together, from a stream's first second; **Speed** shows which. Packed data frames show their raw 12 characters.

## PSK

PSK31 to PSK250. **Modulation** picks BPSK or QPSK (rate 1/2 K=5 code, Viterbi decoded). QPSK depends on sideband: set **Invert** for a lower sideband signal.

## APRS weather

Parses positioned and positionless weather packets into metric wind, gust, temp, rain, snow, humidity, pressure, and luminosity in **Readout**.

## BSS

1200 baud AFSK chat, positions, and call/location requests from Benshi handhelds (Btech UV-Pro, VGC VR-N76) on 2 m / 70 cm / GMRS. Can share a frequency with APRS; wire `events` to **Map**.

## STANAG modem identifier

Identifies HF USB data modems (STANAG 4285, 4529, 4539/110B, MIL-STD-188-110A serial with rate/interleave, 39-tone, 16-tone, 2G ALE). **Window** (2–12 s) trades latency for sensitivity. Template: **HF data modems**.
