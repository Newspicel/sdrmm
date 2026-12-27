---
title: Amateur and HF
description: Notes for FT8, FT4, WSPR, JT65, JT9, MSK144, Q65, FST4, JS8, PSK, APRS, BSS, and STANAG.
---

<figure>
  <img src="/docs/screens/ft8-dark.png" alt="FT8 decoded slots and messages" loading="lazy" />
</figure>

## FT8, FT4 and WSPR

Slots align to server NTP time (or recording timestamp). Runs a second pass (like WSJT-X a7) for weak repeats of recently heard stations. **Time offset** matches WSJT-X DT (0 when the first symbol starts 0.5 s in; FT4 keys 0.3 s in with a ramp, reading ~`-0.15 s`). Wire `events` to [Propagation map](../propagation.md). For transmitting, see [FT8 / FT4](../transmit.md#ways-to-feed-a-transmitter).

**JT65 / JT9:** 1-minute slots. On shared dials, raise **To** to `4000 Hz` to cover JT65 (< 2.5 kHz) and JT9 (> 2.5 kHz) together.

## MSK144, Q65 and FST4

- **MSK144:** 15 s meteor pings; **Audio** sets USB tone (1500 Hz default) and **Tolerance** sets search width.
- **Q65:** match **Period** and **Submode** (A–E).
- **FST4 / FST4W:** match **Period** (FST4W ≥ 120 s). Max **From**–**To** span: 1180 Hz (300 s), 580 Hz (900 s), 280 Hz (1800 s).

## JS8

Decodes Normal (15 s), Fast (10 s), Turbo (6 s), and Slow (30 s) simultaneously (**Speed** shows which). Packed data frames display raw 12 characters.

## PSK

PSK31 through PSK250. **Modulation** selects BPSK or QPSK (rate 1/2 K=5 Viterbi). Enable **Invert** for LSB QPSK.

## APRS

Wire `events` to **Map** to place stations, objects and items. Objects and items show under their own name and leave the map when removed. Packets passed on by a gateway show under their original sender, with the gateway as **Relayed by**.

## APRS weather

Parses positioned and positionless weather packets into metric wind, gust, temperature, rain, snow, humidity, pressure, and luminosity in **Readout**.

## BSS

1200 baud AFSK chat, positions, and location requests from Benshi handhelds (Btech UV-Pro, VGC VR-N76) on 2 m, 70 cm, and GMRS. Can share a frequency with APRS; wire `events` to **Map**.

## STANAG modem identifier

Identifies HF USB data modems (STANAG 4285, 4529, 4539/110B, MIL-STD-188-110A serial with rate/interleave, 39-tone, 16-tone, 2G ALE). **Window** (2–12 s) trades latency for sensitivity. Template: **HF data modems**.
