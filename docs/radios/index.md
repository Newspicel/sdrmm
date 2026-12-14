---
title: Supported radios
description: Compare supported USB and network SDRs, check driver status, and configure Device settings.
---

- **Max rate:** USB or Ethernet can cap throughput lower (Pluto over USB holds ~4 MS/s).
- **Bandwidth:** bounded by analog filter or rate (RSPduo Dual Tuner gets 1.536 MHz per tuner).
- **Bits:** SDRplay drops to 12 bits above 6 MS/s and 8 above 9.2 MS/s; Airspy HF+ delivers 16 bits after decimation.
- **DC spike:** **Yes** and **Small** enable **DC block** by default (except SoapySDR); **Corrected** means the SDRplay API removes it.
- AD9363 boards tune 325 MHz to 3.8 GHz instead of 70 MHz to 6 GHz.
- Releases ship every driver except CR-8.

## Connect a radio

USB radios appear under **Radios** on an empty Device node. See [USB radios](usb.md) for driver setup and [Network and virtual](network.md) for remote servers, recordings, and the signal generator.

On Linux, install your radio's udev rules, join its group (usually `plugdev`), and replug. SDRmm does not need root. If a radio is missing, click **Check hardware** or run:

```sh
sdrmm --doctor
```

## Device controls

- **Converter (MHz):** up/downconverter LO offset so dials show antenna RF (`9750` for a Ku-band LNB, `-125` for a Ham It Up).
- **Multi-lane radios:** gain rows label `iq1`, `iq2`, ... with an **All** row and `-`/`+` lane buttons.
- **Footer:** live **Queue**, **Drops**, **Lost**, and **Clipping** counters.

### Calibration

**PPM** and **Converter** save per physical radio (USB serial or network address) and apply across all workspaces. Give RTL-SDR dongles [unique serials](usb.md#serials) so calibration sticks on replug.
