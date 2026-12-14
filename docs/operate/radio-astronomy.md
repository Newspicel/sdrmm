---
title: Radio astronomy
description: Integrate the hydrogen line, calibrate it, follow a source and map the sky, with FITS out.
---

The **Hydrogen line** example opens this patch:

```patch
[source] Device : 1420.4 MHz
[source] GPS position : Antenna site
[tool] Star tracker : Cassiopeia A
[output] Rotator : Track mode
[tool] Spectrometer : Hydrogen
[output] Sky map : Galactic

Device --iq--> Spectrometer
GPS position --position--> Star tracker
GPS position --position--> Spectrometer
Star tracker --control--> Rotator
Rotator --pointing--> Spectrometer
Spectrometer --events--> Sky map
```

## Spectrometer

Averages the band's power for **Integrate** seconds, then sends one reading and starts over. The plot shows the integration under way against velocity, the **Window** shaded.

- **Offset**, **Width**: the band, empty for the whole lane.
- **Line**: rest frequency. Presets: Hydrogen and the four OH lines.
- **Window**: half width around the line that the baseline leaves out.
- **Baseline**: order of the fit removed outside the window.
- **Az**, **El**: where a dish without a rotator points.

A slew starts the integration over, so a reading belongs to one spot of sky. With a position fix, velocities are against the local standard of rest and readings carry sky coordinates. Without one they are topocentric and have no place on a map.

### Calibration

1. Point at empty sky, integrate, press **Reference**. Spectra become a ratio over it.
2. Point at the ground or an absorber, integrate, press **Hot**. With **Hot** and **Cold** set to their temperatures, spectra read in kelvin.

**Tsys**, when typed, replaces the hot load. **Forget** drops both loads. A load fits only the band it was taken on and does not survive a restart.

**FITS** saves the spectrum as shown, or the last finished reading, with frequency and velocity axes.

## Star tracker

Points every **Rotator** on its `control` wire at the **Target**: Sun, Moon, Cassiopeia A, Cygnus A, Taurus A, Virgo A, Sagittarius A, a J2000 **RA / Dec** or a **Galactic** position. It lets go while the target is down and shows when it rises.

## Sky map

Bins every reading wired into `events` into **Cell** sized cells, **Galactic** or **Equatorial**, and shows **Line area**, **Line peak**, **Continuum** or **Power**. Cells average by integration time. Readings are kept with the workspace, the newest 20,000 per map. **FITS** saves the map as a plate carrée image.

## Fixed dish

Leave the rotator out and type **Az** and **El**. The sky drifts through the beam and each reading lands where the dish looked at its middle.

## Scanning

A **Sky scan** steps the rotator through a grid. Set **Integrate** well under its **Dwell** (60 s at most) and the Spectrometer on the same lane sends a reading for each point.
