---
title: Digital voice and trunking
description: Notes for MPT 1327, P25 Phase 2, Tetrapol, TETRA, DECT, and GSM downlink.
---

## MPT 1327

Decodes control channel grants (GTC), Alohas, acks, and broadcasts. Voice is analog, so [Trunk system](../decoders.md#trunking) follows grants with NFM. Talkgroups map as `prefix × 8192 + ident` (`10/4105` → `86025`).

## P25 Phase 2

Tune the TDMA voice channel; WACN, system ID, and NAC auto-recover from SACCH. **Slot** selects TS1, TS2, or both. Encrypted calls stay muted.

## Tetrapol

12.5 kHz PMR downlinks; scrambling auto-detects (or set **Scrambling**). Select **VHF** for 70–87 MHz. Logs cell, group, paging, and traffic burst duration. Voice audio and uplinks are not decoded.

## TETRA

25 kHz downlink carrier, no setup needed. Logs cell ID (MCC/MNC/colour code/LA), grants, voice markers, SDS (status, text, LIP positions on **Map**, raw hex), and mobility events. Voice audio is not decoded; air-encrypted cells log identity only.

## DECT

Surveys base stations and plays unencrypted 32 kbit/s G.726 audio (needs a 1.9 GHz radio wider than 1.728 MHz, e.g. HackRF or SDRplay).

- **EU:** 1880–1900 MHz (ch 0 = 1897.344 MHz stepping down 1.728 MHz; **Band** centre 1889.568 MHz at 20 MS/s).
- **US:** 1920–1930 MHz (stepping up from 1921.536 MHz; **Band** centre 1924.992 MHz at 10 MS/s).
- **Span:** **Carrier** (2.304 MS/s) or **Band**. **Side:** Base, Handset, or Both.
- Encryption shows active after an observed grant; encrypted calls stay muted.
- The survey is tested on air; voice only against our own modulator.

## GSM downlink

Monitors one C0 downlink carrier (541.667 kS/s, 200 kHz). Decodes BCCH/CCCH (cell ID, neighbours, paging, assignments). Enable **Follow** for non-hopping SDCCH/8 or SDCCH/4 on the same ARFCN (LAPDm, RR/MM/CC/SS/SMS, A5 cipher command). Ciphered traffic and hopping channels are not decoded.
