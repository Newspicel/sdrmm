# Radio astronomy

Hydrogen line observing from a patch: integrate a band, calibrate it, point at the sky, map it,
save FITS. Works with a fixed dish (drift scans) and with a rotator.

## Goals
- Mean power spectra integrated for minutes, baseline removed, in kelvin after hot/cold.
- 1420.405 MHz shown against LSR velocity.
- A rotator follows the Sun, the Moon, a radio source or any RA/Dec or l/b.
- Readings accumulate into a sky map that survives a restart.
- FITS out of the spectrum and the map.

## Non-goals
Interferometry, pulsars, planets, refraction and nutation (a dish beam is degrees wide).

## Approaches
1. **Three nodes and a pointing wire (picked).** Spectrometer, Star tracker, Sky map. A Rotator
   says where it points on a new `pointing` wire; readings ride the events wire.
2. Pointing on the position wire, as heading and pitch. No new payload, but a Rotator with a
   position output closes unguarded loops through every position reader that drives it
   (rotator, satellite, rotator).
3. Grow Sky scan into the spectrometer. It keeps the loudest level of a dwell, which is the
   opposite of integration, and it would then do two jobs.

## Parts
- `orbit::sky`: J2000 equatorial, galactic and horizontal frames, precession, Sun, Moon,
  LSR correction, radio velocity, horizon crossing.
- `dsp::measure::radiometer`: linear integration, reference and polynomial baseline, Y factor
  calibration, line fit.
- `recorder::fits`: primary image HDU writer.
- **Rotator** gives `pointing`: where its antenna points.
- **Spectrometer** (tool): `iq`, `position`, `pointing` in, `events` out. Reads the lane's
  background spectrum, so every sample counts once. Without a pointing wire it uses its own Az
  and El. `running` is part of the node, so it resumes after a restart. Captures stay raw and
  are reduced on view, so baseline, window and loads apply at once. Actions: clear, reference,
  hot, forget. Loads live in memory and fit only their band. FITS download.
- **Star tracker** (tool): `position` in, `control` out to rotators, steered like Aim. Lets go
  while the target is down.
- **Sky map** (output): `events` in. Keeps raw readings in the `sky_readings` table, bins them
  in galactic or equatorial cells per its settings, FITS download.
- Event kind `sky`: one finished integration with its pointing, level and line.
- Actions go through the node action endpoint; statuses come over the socket.

Sky scan stays as it is: it sweeps the rotator, and a Spectrometer on the same lane fills a Sky
map while it does.

## Builder's calls
Catalog of sources, cell sizes, plot drawing, limits.
