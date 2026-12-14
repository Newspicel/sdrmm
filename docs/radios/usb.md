---
title: USB radios
description: Driver setup, hardware notes, and platform quirks for USB and Ethernet SDRs.
---

## RTL-SDR

Built-in driver for **R820T / R828D** tuners only (E4000, FC0012/13, FC2580 are refused). Rates: 225–300 kHz or 900 kHz–3.2 MHz; BW: 290 kHz–8 MHz. **Direct sampling** (`off`/`i`/`q`) is hidden on Blog V4 / V4 Lite (built-in HF upconverter). Windows needs WinUSB via Zadig.

### Serials

Many dongles ship with serial `00000001`. SDRmm prompts once to write a unique serial to EEPROM (close, write, replug) so settings and calibration stick across ports. Clones without EEPROM cannot persist serials.

## KrakenSDR

Five shared-clock tuners (`KrakenSDR <hub> lane 1`–`5`; KerberosSDR has four), max 2.56 MS/s, no vendor Pi image needed. Wire all lanes into one [Array](../operate/arrays.md) in antenna order (tier locks to **Shared clock**).

- **Lane 1** controls the noise source and all five bias tees and must stay open and wired.
- **Calibration:** Array triggers the noise source on retune, gain change, and every minute (antennas disconnect and processors pause). Gain steps shift phase up to ~10°.
- **Errors:** `Noise clips, lower gain` (> 75% clipped); `Noise needs all lanes` (incomplete bank). Check **Coherent banks** in `sdrmm --doctor`.

Tested on hardware from [KrakenRF](https://www.krakenrf.com).

## HackRF

Built-in. Controls: LNA (8 dB steps), VGA (2 dB steps), +14 dB **Amp** (shared RX/TX), baseband **BW**, **Bias tee**. Put 20 MS/s on its own USB 2 bus to avoid drops.

## Airspy

Built-in (omit `airspy`/`airspyhf` features to use SoapySDR).

- **R2 / Mini:** 24 MHz–1.8 GHz; LNA, Mixer, VGA in firmware steps; AGC on LNA, mixer, or both; bias tee.
- **HF+ / Discovery:** 1 kHz–31 MHz and 60–260 MHz; **Amp** (+6 dB), **Attenuator** (6 dB steps to -48 dB), low/high **AGC**, factory **PPM** init. Centres below 180 kHz (84 kHz narrow) clamp to that floor while covering lower signals.

Tested on hardware from [Airspy](https://airspy.com).

## FUNcube Dongle Pro+

Built-in, fixed 192 kS/s. Controls: LNA/Mixer toggles, IF gain 0–59 dB (overloads above ~25 dB with LNA+Mixer on), IF BW 200 kHz–8 MHz, RF filter, bias tee, PPM.

<details>
<summary>OS setup (Linux udev, Windows Zadig, macOS Microphone permission)</summary>

- **Linux:** detaches sound/HID drivers over raw USB. Add udev rule:
  `SUBSYSTEM=="usb", ATTRS{idVendor}=="04d8", ATTRS{idProduct}=="fb31", MODE="0660", GROUP="plugdev"`
- **Windows:** in Zadig, enable **List All Devices**, disable **Ignore Hubs or Composite Parents**, select **FUNcube Dongle V2.0 (Composite Parent)**, install WinUSB.
- **macOS:** streams via Core Audio. Allow **Microphone** for SDRmm (or terminal) in System Settings, or samples read as silence.

</details>

Tested on hardware from [FUNcube Dongle](https://www.funcubedongle.com).

## ESP-SDR

Uses an ESP32 flashed with [ESP-SDR](https://github.com/ESPARGOS/esp-sdr) ([browser flasher](https://espargos.net/espsdr/app/flash.html)). Reliable on 2.4 GHz (5 GHz on C5); 80/40/16 MS/s, 8 or 10 bits.

- **Serial:** captures bursts (4096 samples default, ~0.1 s gap at 921.6 kBd). Auto-probes 2 MBd, 1 MBd, 921.6 kBd (CP2102 needs `CONFIG_ESP_SDR_UART_BAUD=921600`). Linux requires the `dialout` group.
- **Ethernet (ESP32-S31 `esp32s31-stream`):** gapless 4–40 MS/s at 8 bits (2150–2800 MHz). Add via **Network → ESP-SDR** (Gigabit required for 40 MS/s).

## AntSDR

Connects directly to Pluto firmware `iiod` (no `libiio`; UHD images unsupported; `e310v2` does not run on E310). E310 RX1/RX2 share a synthesizer (phase coherent) and lock antenna/TX ports in firmware. Auto-discovers `ant.local` and `192.168.1.10`. Windows needs [PlutoSDR drivers](https://wiki.analog.com/university/tools/pluto/drivers/windows).

<details>
<summary>Direct Ethernet setup and UDP streaming (sdrmm-iqlinkd)</summary>

**Direct Ethernet:** board defaults to `192.168.1.10`. Give your Ethernet port static IPv4 `192.168.1.100/24` with **no gateway** so internet stays on Wi-Fi. On Linux:

```sh
nmcli connection add type ethernet ifname <port> con-name antsdr ipv4.method manual ipv4.addresses 192.168.1.100/24
```

For router LANs outside `192.168.1.x`, connect via USB and edit `ipaddr_eth`/`netmask_eth` in `config.txt` (SSH: `root` / `analog`).

**UDP streaming (`sdrmm-iqlinkd`, ~20 MS/s vs ~15 MS/s `iiod`):** auto-detected on UDP port `30432`:

```sh
rustup target add armv7-unknown-linux-musleabihf
cargo build --release --target armv7-unknown-linux-musleabihf -p sdrmm-iqlinkd
scp -O target/armv7-unknown-linux-musleabihf/release/sdrmm-iqlinkd root@192.168.1.10:/mnt/jffs2/
ssh root@192.168.1.10 'echo "/mnt/jffs2/sdrmm-iqlinkd > /tmp/iqlinkd.log 2>&1 &" > /mnt/jffs2/autorun.sh; reboot'
```

</details>

Tested on hardware from [MicroPhase](https://www.microphase.cn/).

## PlutoSDR and other AD936x boards

Direct `iiod` over USB or Ethernet (auto-discovers `pluto.local`, `192.168.2.1`, `ant.local`, `192.168.1.10`). Rates ~260 kS/s–61.44 MS/s (FPGA decimates below 2.08 MS/s); 2×2 boards are phase coherent.

- 8 fast-lock profiles cut repeat retunes from ~10 ms to ~2 ms; TX synth sleeps when idle.
- Extra controls expose per-lane AGC thresholds, quadrature/DC tracking, dual DDS TX **Tone**, chip state/calibration, external **LO**, and 1 Hz temperature/RSSI.
- Linux requires `libiio` udev rules (`sdrmm --doctor` checks them).

## SDRplay

Install [SDRplay API 3.15+](https://www.sdrplay.com/downloads/) and run `sdrplay_apiService` (no SoapySDR needed; no vendor code bundled). Without it, an attached RSP shows red. SoapySDR's `miri` module is not used. RF (LNA) and IF (0–39 dB) sliders increase gain upward; AGC runs IF at 5/50/100 Hz.

- **RSPduo:** Tuner 1, Tuner 2, Dual Tuner (≤ 2 MS/s each), Master, and Slave appear separately (busy modes hidden).
- Containers: [Docker SDRplay](../server/deployment.md#sdrplay-receivers). Remote RSPs: [SDRconnect](network.md#sdrconnect).

## Aaronia SPECTRAN V6

Supports **V6 PLUS** and **V6 ECO** via [RTSA-Suite PRO](https://aaronia.com/en/support/downloads) (Windows/Linux; close RTSA-Suite before opening in SDRmm; run `setup_udev.sh` on Linux). Override path with `SDRMM_AARONIA_DIR`.

- **V6 PLUS:** selectable `Rx1` / `Rx2` inputs, clocks up to 491.52 MS/s (80–245 MHz RTBW by model).
- **V6 ECO:** fixed 61.44 MS/s clock (40 MHz RTBW), single RX input.
- **GAIN** is inverted reference level (`20 dB` = `-20 dBm` full scale). Sample rate is `1.5 × span` (two-thirds clean); TX is half-duplex (0 dBm full scale before TX gain).

## Tektronix RSA

Supports **RSA306**, **RSA500**, and **RSA600** via the [RSA API](https://www.tek.com/en/support/software/application/rsa-application-programming-interface-api-for-64bit-windows-v560295) (Windows/Linux; close SignalVu-PC first; on Linux place `libRSA_API.so` on the library path). Set `SDRMM_TEKTRONIX_DIR` if outside `C:\Tektronix\RSA_API`. One analyser per process.

- **GAIN** is inverted reference level (`20 dB` = `-20 dBm` full scale). **Preamp**, **ATT**, and **Auto attenuation** appear where supported. **Frequency ref:** internal, external 10 MHz, or GNSS.
- Rates: 56 MS/s and halves down to 13.67 kS/s (71% clean). Retuning pauses a few ms; rate or gain changes restart the stream.
- Tested on RSA306 only.

## Signal Hound

Supports **BB60A/C/D**, **SP145**, **SM200A/B**, and **SM435B** (USB) via [Spike](https://signalhound.com/spike/) API libraries (Windows/Linux; close Spike first). On Linux copy `libbb_api.so` (with `libftd2xx.so`), `libsp_api.so`, or `libsm_api.so` from the [SDK](https://signalhound.com/software/signal-hound-software-development-kit-sdk/) to `/usr/local/lib` and install its udev rule. Override path with `SDRMM_SIGNALHOUND_DIR`. Each family needs only its own library.

- **GAIN** is inverted reference level (`20 dB` = `-20 dBm` full scale), -20 to 40 dB (up to 20 dB on SP145); attenuator and preamp are chosen automatically. **ADC** shows `overload` while clipping. **Frequency ref:** internal or external 10 MHz (not on BB60A).
- Rates: top rate and halves below. BB60: 40 MS/s to 4.88 kS/s (27 MHz wide at 40 MS/s). SP145: 61.44 MS/s to 7.5 kS/s. SM: 50 MS/s. Retunes, rate changes, or gain changes across 5 dB steps restart the stream (~40 ms).
- Tested on BB60D and SP145. SM is from the API manual; SM200C and SM435C (10 GbE) are not supported.

**Generators:** **VSG60A** (30 MHz–6 GHz) and **VSG200** (100 kHz–20 GHz) transmit only, 12.5 kS/s to 54 MS/s. Place `vsg_api.dll` / `libvsg_api.so` next to SDRmm or in `SDRMM_SIGNALHOUND_DIR`.

- **TX** sets full-scale output in dBm (-120 to 10, default -30).
- Live setting changes take effect ~0.5 s later.
- Tested on VSG60A; VSG200 is from the API manual.

## Dragon Labs CR-8

8 phase-coherent lanes (`iq1`–`iq8`), 24 MHz–1.766 GHz, fixed 12.5 MS/s, internal or external clock. Not in packaged builds: build with `--features cr8`, install the vendor SDK (override with `SDRMM_DLCR_LIBRARY`), and verify with `sdrmm --doctor`.

## SoapySDR

Covers bladeRF (`SoapyBladeRF`), LimeSDR (`SoapyLMS7`), USRP (`SoapyUHD`), and remote servers (`SoapyRemote`). Loads at runtime (0.8 or 0.9); built-in drivers take precedence. Probed out-of-process for crash isolation (`SDRMM_SOAPY_PROBE=in-process` to debug).

<details>
<summary>Install commands and environment variables</summary>

| System | Core | Example module |
|---|---|---|
| Debian / Ubuntu / RPi OS | `sudo apt install libsoapysdr0.8` | `soapysdr-module-bladerf` |
| Fedora | `sudo dnf install SoapySDR` | `soapy-uhd` |
| Arch | `sudo pacman -S soapysdr` | `soapybladerf` |
| macOS | `brew install soapysdr` | `pothosware/pothos/soapybladerf` |
| Windows | [PothosSDR](https://github.com/pothosware/PothosSDR/wiki/Tutorial) | Included |
| NixOS | [`soapyPlugins`](../start/install.md#nix) | Via override |

Custom paths: `SDRMM_SOAPY_LIBRARY`, `SOAPY_SDR_ROOT`, `SOAPY_SDR_PLUGIN_PATH`. Test with `SoapySDRUtil --find`.

</details>
