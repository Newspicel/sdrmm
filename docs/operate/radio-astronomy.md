---
title: Radio astronomy
description: Hydrogen-line spectroscopy, hot/cold calibration, celestial tracking, sky mapping, and FITS export.
---

Open **Library → Examples → Hydrogen line** for this patch:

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

Integrates band power for **Integrate** seconds, emits one reading, and restarts. The plot shows the active integration against radial velocity with **Window** shaded.

- **Offset**, **Width:** observed band (blank = full lane).
- **Line:** rest frequency (presets: Hydrogen and four OH lines).
- **Window:** half-width around the line excluded from baseline fitting.
- **Baseline:** polynomial order subtracted outside the window.
- **Az**, **El:** fixed pointing when no rotator is wired.

Slewing resets the current integration. With a GPS fix, velocities convert to LSR and readings carry sky coordinates; without one, velocities stay topocentric and cannot be mapped.

### Calibration

1. Point at blank sky, integrate, and click **Reference** for ratio spectra.
2. Point at ground or absorber, integrate, and click **Hot**. Set **Hot** and **Cold** temperatures to read in kelvin.

Typing **Tsys** overrides the hot load; **Forget** clears both loads. Calibration applies only to the current band and resets on restart. **FITS** exports the current or last completed spectrum with frequency and velocity axes.

## Star tracker

Points wired **Rotators** (`control`) at **Target**: Sun, Moon, Cassiopeia A, Cygnus A, Taurus A, Virgo A, Sagittarius A, J2000 **RA / Dec**, or **Galactic** coordinates. Releases control while below horizon and shows next rise time.

## Sky map

Bins incoming `events` into **Cell**-sized **Galactic** or **Equatorial** cells, plotting **Line area**, **Line peak**, **Continuum**, or **Power** (weighted by integration time). Stores the newest 20,000 readings in the workspace. **FITS** exports a plate carrée image.

## Fixed dish and scanning

- **Fixed dish:** omit Rotator and enter **Az** and **El** for drift-scan readings.
- **Grid scan:** wire **Sky scan** to Rotator and set Spectrometer **Integrate** well below Sky scan **Dwell** (max 60 s).
