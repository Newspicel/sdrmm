---
title: Aviation and marine
description: Notes for Inmarsat, Iridium, UAT 978 MHz, and 406 MHz beacons.
---

ADS-B, ACARS, VDL2, HFDL, AIS, DSC, and NAVTEX require only a frequency and an `events` wire.

<figure>
  <img src="/docs/screens/ais-dark.png" alt="AIS ship positions plotted on the map" loading="lazy" />
</figure>

## Inmarsat and Iridium

- **Inmarsat Classic Aero:** pick **Channel** (P to aircraft, R/T from aircraft, or C signalling). No voice audio.
- **Iridium:** single 50 kHz channel, or set **Span** (1, 2.5, 5, or 10 MHz) to decode bursts across the middle 80% of a matching radio rate.
- **Inmarsat STD-C:** plots EGC areas (NAVAREA/METAREA, coastal, rectangles, circles) on **Map**.

## UAT

978 MHz US GA below 18,000 ft (device rate ≥ **2.083334 MS/s**). Aircraft and TIS-B merge into ADS-B tables and Map. **FIS-B** decodes text weather and NOTAMs (10 min deduplication; no NEXRAD graphics or multi-uplink NOTAMs).

## 406 MHz beacons

First-generation COSPAS-SARSAT EPIRBs, ELTs, and PLBs. Default 20 kHz channel at **406.034 MHz** covers 406.025–406.040 MHz. Logs 15-hex ID, country, protocol, self-test flag, and Map position (**Beacons** layer). Second-generation beacons are not decoded.
