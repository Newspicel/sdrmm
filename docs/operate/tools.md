---
title: Tools
description: Antenna calculator, NanoVNA sweep analyser, and codeplug radio programmer under Library → Tools.
---

> [!NOTE]
> NanoVNA and Radio programmer talk to USB devices connected to the **server**, not the browser machine.

## Antenna calculator

Designs and simulates dipoles, folded/inverted-V dipoles, EFHWs, ground planes, 5/8 verticals, J-poles, quad loops, and Yagis with a built-in method-of-moments solver:

- Cut list, current distribution, **Trim** to resonance, SWR/impedance/Smith/pattern plots, **Matching** networks, and wideband **Resonances** (`0.4×–3.2×`).
- **Save to NanoVNA** overlays the model on live sweeps; **Export** writes NEC or Touchstone `.s1p`. Cut 2–5% long and trim on site.

## NanoVNA

USB sweep analyser with **Live** continuous sweeps, SWR, return loss, impedance, phase, S21, group delay, cable **Distance** (TDR with velocity factor and **Low-pass grid**), 4 markers, band summaries, **Match to 50 Ω**, saved trace overlays, `.s1p`/`.s2p`/CSV import/export, and guided SOLT **Calibrate**.

## Radio programmer

Supports **AnyTone AT-D890UV** and **Radtel RT-4D** (channels, zones, contacts, group/scan lists, radio IDs). **Write to radio** reads first and sends only what changed; an RT-4D takes whole tables, checks each page and needs stock firmware 3.18 or newer; **Copy for that radio** converts between models; **Merge in** combines codeplugs.
