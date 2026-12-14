---
title: Rotators
description: Control GS-232, Winegard, rotctld, or virtual mounts for satellites, targets, radio astronomy, and sky scans.
---

Set **Rotator** to **Track** mode and wire one or more controllers to `control`:

```patch
[channel] Radiosonde : 403 MHz
[source] GPS position : Antenna site
[tool] Aim : Az / El target
[output] Rotator : Track mode

Radiosonde --events--> Aim
GPS position --position--> Aim
Aim --control--> Rotator
```

## Multiple controllers

Wire multiple controllers into one Rotator's `control` port. Among overlapping passes, the highest-elevation pass wins until LOS. Passes override Aim and Sky scan. When no pass is up, the next rising satellite pre-positions the dish. **Following** and **Pass** show the active controller.

```patch
[tool] Satellite : NOAA 19
[tool] Satellite : METEOR-M2 3
[output] Rotator : Track mode

NOAA 19 --control--> Rotator
METEOR-M2 3 --control--> Rotator
```

A Satellite gates its wired Devices and Recorders only while the Rotator follows it. **Sky scan** sweeps between passes and pauses during passes.

## Hardware and settings

- **Links:** **GS-232** (serial), **Winegard** Trav'ler (57600 baud ODU/MOT/DCM; auto-reads SM/LG motor steps, 445° az / 94° el limits, retries dropped moves), Hamlib **rotctld** (`127.0.0.1:4533`), or **Virtual** (6°/s az, 3°/s el).
- **Settings:** **Mode** (Track / Manual / Park / Stop), **Axes** (Az+El or Az), **Range** (360° / 450° / 540° overlap), **Heading** (mount 0° compass offset), **Flip** (180° zenith flip), **Step** (motor deadband). Passes pre-plan overlap to avoid mid-pass unwinds.

## Track targets (Aim)

Wire any position decoder (Radiosonde, ADS-B, APRS) `events` + antenna `GPS position` → **Aim** → **Rotator**. Tracks the newest target by default, or filter by serial/ID in **Follow**.

## Radio sources (Star tracker)

Wire antenna `GPS position` → **Star tracker** → **Rotator** and pick a **Target**. The `pointing` output feeds [Spectrometer](radio-astronomy.md).

## Passive RF survey (Sky scan)

Wire `Device iq` → **Sky scan** → **Rotator**. Set band (**Offset**, **Width**), grid (**Az/El** bounds, **Step**), and **Dwell**. Sweeps alternating rows and plots a sky heat map with peak bearing (editing settings stops and clears).
