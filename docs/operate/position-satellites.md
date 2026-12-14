---
title: Position and satellites
description: GPS/heading sources, satellite pass prediction, Doppler tracking, and pass-gated hardware.
---

```patch
[source] GPS position : Fixed, serial, gpsd, or phone
[tool] Satellite : Orbit & Doppler
[source] Device : Opens 30 s before AOS
[channel] Meteor LRPT : Doppler-tracked
[output] Rotator : Track mode
[output] Transmitter : Follows uplink
[output] Map : Footprint & track

GPS position --position--> Satellite
Satellite --control--> Device
Satellite --control--> Meteor LRPT
Satellite --control--> Rotator
Satellite --control--> Transmitter
Satellite --events--> Map
```

## GPS position

One **GPS position** node feeds ADS-B, Array, Map, Passive radar (`tx`), Propagation map, Recorder, Satellite, Signal hunt, Signal survey, and Triangulation.

| Source | Input | Heading (true north) |
|---|---|---|
| **Receiver** | Serial/USB NMEA on server | `HDT` / `THS` (drops > 2 s old; ignores magnetic) |
| **Network** | `gpsd` (`127.0.0.1:2947`) | `ATT` reports (drops > 2 s old) |
| **Fixed** | Manual lat/lon | None |
| **Phone** | Paired [phone](phones.md) | Fused compass, gyro, and GPS |

Serial and `gpsd` reconnect automatically; lost fixes stop feeding consumers.

## Satellites

1. Wire **GPS position** → **Satellite** `position`.
2. Search by name or NORAD ID (or paste TLEs) and select a **Signal** (or set frequency manually).
3. Wire Satellite `control` → decoders for continuous Doppler tracking (Device follows on Auto).

- **Pass-gated hardware:** wire Satellite `control` → Device `control` (opens 30 s before AOS, closes at LOS; manual **Stop** overrides) and armed Recorder `control`.
- **Rotator and Map:** wire `control` → [Rotator](rotators.md) (Track mode) and `events` → **Map**.
- **Uplink:** wire `control` → [Transmitter](transmit.md) `control`. Tracks Doppler-corrected uplink (**Send on**) from 30 s before AOS to LOS, then restores Transmitter frequency. Never arms or keys automatically.
- Orbits pull from CelesTrak and transmitters from SatNOGS DB (2 h cache; warns past 7 days old).
