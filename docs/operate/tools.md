---
title: Tools
description: Antenna calculator, NanoVNA sweep analyser, and codeplug radio programmer under Library → Tools.
---

> [!NOTE]
> NanoVNA and Radio programmer talk to USB devices connected to the **server**, not the browser machine. For a radio on your own computer, use [cps.sdrmm.com](https://cps.sdrmm.com).

## Antenna calculator

Designs and simulates dipoles, folded/inverted-V dipoles, EFHWs, ground planes, 5/8 verticals, J-poles, quad loops, and Yagis with a built-in method-of-moments solver:

- Cut list, current distribution, **Trim** to resonance, SWR/impedance/Smith/pattern plots, **Matching** networks, and wideband **Resonances** (`0.4×–3.2×`).
- **Save to NanoVNA** overlays the model on live sweeps; **Export** writes NEC or Touchstone `.s1p`. Cut 2–5% long and trim on site.

## NanoVNA

USB sweep analyser with **Live** continuous sweeps, SWR, return loss, impedance, phase, S21, group delay, cable **Distance** (TDR with velocity factor and **Low-pass grid**), 4 markers, band summaries, **Match to 50 Ω**, saved trace overlays, `.s1p`/`.s2p`/CSV import/export, and guided SOLT **Calibrate**.

## Radio programmer

Supports **AnyTone AT-D890UV** and **Radtel RT-4D** (channels, zones, contacts, group/scan lists, radio IDs, ARC4/AES keys). **Write to radio** reads first and sends only what changed; an RT-4D needs stock firmware 3.18 or newer, an AT-D890UV was tested on 1.05 and restarts after each transfer; **Copy** converts between models; **Merge** combines codeplugs.

The band map over **Channels** shows where they sit: click a mark to pick its channel. Search and **Zone** narrow the list, the arrow keys go through it.

Everything in a codeplug can be edited, added and removed. **Settings** holds the rest of each radio: buttons, display, sound, power, VFO, FM and airband stations, DTMF and tone calls, APRS, messages, hotkeys, roaming. **As on radio** leaves a setting, a table or a whole section to the radio, so a write never touches it. **More** in **Channels** opens what only that model has per channel.

**Groups** in the library programs many radios alike: pick one **Shared codeplug**, add each person with name, DMR ID and radio, then **Write** each one. Every radio gets the same channels, talkgroups, color codes and keys, its own DMR ID, and everyone else as a private contact. Edit the shared codeplug and the list shows which radios are out of date.

**Faster RT-4D:** hold **#** while switching it on. Reads take about 12 s instead of 40 s.

### In the browser

[cps.sdrmm.com](https://cps.sdrmm.com) is the same programmer without a server or account, in Chrome or Edge on a computer. **Connect radio** picks the port. Codeplugs stay in that browser: **Download** keeps a copy, **Open file** adds one. Downloads hold encryption keys in plain text unless you pick **Codeplug without keys**.
