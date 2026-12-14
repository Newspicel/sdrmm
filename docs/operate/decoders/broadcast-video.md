---
title: Broadcast and video
description: Notes for DAB/DAB+, DRM, HD Radio, DVB-T/T2, DATV, ATSC, ATV, and SSTV.
---

<div class="shots">
  <figure>
    <img src="/docs/screens/sstv-dark.png" alt="Robot 36 SSTV received picture" loading="lazy" />
    <figcaption><strong>SSTV:</strong> Robot 36 with slant correction.</figcaption>
  </figure>
  <figure>
    <img src="/docs/screens/atv-dark.png" alt="625-line analog television picture" loading="lazy" />
    <figcaption><strong>ATV:</strong> 625-line PAL with Transform PAL chroma split.</figcaption>
  </figure>
</div>

## DAB and DAB+

2.048 MS/s, auto-corrects up to 40 kHz offset. **Readout** shows dynamic label and slideshow; **Decoder log** offers MOT file downloads; IP services feed [IP data](../network-export.md#ip-data).

## DRM

**Mode** picks DRM30 (A–D), DRM+ (E), or Auto; **BW** sets 4.5–20 kHz on DRM30 (tune reference frequency). Plays AAC, HE-AAC, HE-AAC v2, and xHE-AAC.

## HD Radio

**Band** picks FM (558 kS/s) or AM (46.5 kS/s); identified signals set it. FM: MP1, MP2, MP3, MP11, MP5 and MP6, programs on P2, P3 and P4 included; in MP5 and MP6 P1 is combined with its delayed copy P1'. AM: hybrid MA1 and all-digital MA3. AM P3 rides on sidebands 15 dB under the primary ones and needs about 10 dB MER there, which the status reports as `p3_mer_db`. BER counts P1, and a frame counts as decoded once a PDU in it does. Plays HD1–HD8. Decodes SIS metadata, dynamic labels, and HDC/HE-AAC audio (parametric stereo plays mono).

## DVB-T/T2 and DATV

Wire `audio` → **Speaker** and `video` → **Video**.

- **DVB-T/T2:** set **Standard** and **BW** (`1.7 MHz` fits 2.048 MS/s); optionally pick **Low priority** or **PLP**.
- **DVB-S/S2:** set **Rate** (100 kBd–4 MBd; radio needs `rate × (1 + roll-off)`). DVB-S auto-detects FEC (0.35 roll-off); DVB-S2 auto-detects MODCOD/VL-SNR (set **Roll-off** and optional multistream **Stream**). GSE feeds [IP data](../network-export.md#ip-data).
- **Superframes:** DVB-S2X Annex E formats 0–7 (set **Ref/Data code** or enable **Code search**).

## ATSC

Tune the channel centre. Wire `audio` → **Speaker** and `video` → **Video**.

- **ATSC 1.0:** 8VSB at 10.76 MS/s. Plays MPEG-2 transport streams; PSIP names the services.
- **ATSC 3.0:** OFDM at 6.912 MS/s. Pick a **PLP** or leave it on auto. Transport stream PLPs play; IP PLPs (ROUTE, MMT) leave as [IP data](../network-export.md#ip-data). MIMO, channel bonding and the LDM enhanced layer are not decoded.

## ATV

625, 525, or 405 lines; AM (tune vision carrier; VSB Nyquist slope) or FM. **Colour:** PAL (Transform PAL; **Split 3D** sharpens stills at +3 frames / ~2× CPU), NTSC (adaptive line comb), or SECAM (625 lines).

## SSTV

Tune USB dial frequency. **Mode** defaults to **Follow VIS**; keep **Slant** on; **Partial** saves faded passes. Supports Robot 36/72, Martin M1/M2, Scottie S1/S2/DX, PD50/90/120/180, Wraase SC2-180. Wire `video` → **Video** to save PNGs.
