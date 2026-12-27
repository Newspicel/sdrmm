<p align="center">
  <img src="assets/icon.svg" alt="SDRmm logo" width="96" height="96">
</p>

# SDRmm

A software-defined radio application for listening, decoding, and recording. Connect radios,
channels, and displays in **Patch** view, then pin your everyday controls to **Rack** view.

Run the desktop app with a local SDR, or place the server near your antenna and connect through
a browser. Both use the same receiver engine and interface.

Read the [docs](https://sdrmm.com/docs/). Questions or ideas? Join the
[Discord](https://discord.gg/dYaRyGwBNw).

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/patch-light.png">
    <img src="assets/screenshots/patch-dark.png" alt="A receiver patch with three channels, a speaker, recording, and network IQ output">
  </picture>
</p>

## Install

Download a desktop installer or portable server from
[GitHub Releases](https://github.com/Newspicel/sdrmm/releases), or
[build](https://sdrmm.com/docs/develop/building) it yourself.
The [installation guide](https://sdrmm.com/docs/start/install)
covers macOS, Windows, Linux, Homebrew, APT, DNF, Nix, and Docker.

## Start with an RTL-SDR

1. Plug in the RTL-SDR and pick it on the **Device** node. Set the rate to **2.4 MS/s**.
2. Add a **WFM** channel from **+ Add** and set it to a local FM station.
3. Wire Device `iq` to WFM `iq`, and WFM `audio` to the Speaker.
4. Start the Speaker. Press `p` on a node to pin it to the Rack.

[Your first receiver](https://sdrmm.com/docs/start/first-receiver) walks
through it. [Radios](https://sdrmm.com/docs/radios) covers other hardware.

## What it supports

- **Listening:** [AM, NFM, WFM with stereo and RDS, SSB](https://sdrmm.com/docs/operate/channels), digital voice
  (DMR, P25, NXDN, D-STAR, FreeDV, M17), and [noise reduction](https://sdrmm.com/docs/operate/channels#audio).
- **Decoding:** [aircraft, ships, pagers, amateur modes, weather satellites, radiosondes, DAB, DRM,
  and DVB](https://sdrmm.com/docs/operate/decoders#catalog).
- **Displays:** [spectrum, waterfalls, maps, decoded messages, and video](https://sdrmm.com/docs/operate/displays).
- **Recording:** [device IQ, channel baseband, audio, and each call](https://sdrmm.com/docs/operate/recording),
  with a pre-roll and SigMF playback.
- **Transmitting:** [NFM, WFM, AM and SSB voice, sound files, and APRS](https://sdrmm.com/docs/operate/transmit).
- **Finding signals:** [scanning, signal identification, band monitoring, and transmitter
  hunting](https://sdrmm.com/docs/operate/finding-signals).
- **Arrays:** [coherent arrays](https://sdrmm.com/docs/operate/arrays),
  [direction finding](https://sdrmm.com/docs/operate/direction-finding), and
  [passive radar](https://sdrmm.com/docs/operate/passive-radar).
- **Location:** [GPS and satellite tracking](https://sdrmm.com/docs/operate/position-satellites),
  [rotators](https://sdrmm.com/docs/operate/rotators), and a
  [propagation map](https://sdrmm.com/docs/operate/propagation).
- **Phones:** [iPhone and Android remote](https://sdrmm.com/docs/operate/phones) with CarPlay and Android Auto.
- **Tools:** [antenna calculator, NanoVNA, and radio programmer](https://sdrmm.com/docs/operate/tools).
- **Automation:** [REST, WebSocket, and MCP](https://sdrmm.com/docs/server/api), plus
  [network IQ, webhooks, MQTT, and databases](https://sdrmm.com/docs/operate/network-export).

## Screenshots

<table>
<tr><th width="50%">Spectrum and waterfall</th><th width="50%">Rack view</th></tr>
<tr><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/spectrum-light.png"><img width="100%" src="assets/screenshots/spectrum-dark.png" alt="Spectrum with the tuned channel marked"></picture></td><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/rack-light.png"><img width="100%" src="assets/screenshots/rack-dark.png" alt="Three receivers in the rack"></picture></td></tr>
<tr><th width="50%">FT8 decoding</th><th width="50%">Signal identification</th></tr>
<tr><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/ft8-light.png"><img width="100%" src="assets/screenshots/ft8-dark.png" alt="Decoded messages from a recorded 20 m FT8 slot"></picture></td><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/ident-light.png"><img width="100%" src="assets/screenshots/ident-dark.png" alt="Signal measurements and candidate protocols"></picture></td></tr>
<tr><th width="50%">Aircraft positions</th><th width="50%">Ship positions</th></tr>
<tr><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/adsb-light.png"><img width="100%" src="assets/screenshots/adsb-dark.png" alt="ADS-B aircraft and decoder log"></picture></td><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/ais-light.png"><img width="100%" src="assets/screenshots/ais-dark.png" alt="AIS position in Hamburg harbour"></picture></td></tr>
<tr><th width="50%">Slow-scan television</th><th width="50%">Amateur television</th></tr>
<tr><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/sstv-light.png"><img width="100%" src="assets/screenshots/sstv-dark.png" alt="Robot 36 SSTV picture"></picture></td><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/atv-light.png"><img width="100%" src="assets/screenshots/atv-dark.png" alt="625-line ATV test image"></picture></td></tr>
<tr><th width="50%">Pager messages</th><th width="50%">Broadcast FM</th></tr>
<tr><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/pocsag-light.png"><img width="100%" src="assets/screenshots/pocsag-dark.png" alt="POCSAG messages with webhook output"></picture></td><td><picture><source media="(prefers-color-scheme: light)" srcset="assets/screenshots/rds-light.png"><img width="100%" src="assets/screenshots/rds-dark.png" alt="RDS station name, text, and alternate frequencies"></picture></td></tr>
</table>

## Thanks

[KrakenRF](https://www.krakenrf.com), [Airspy](https://airspy.com),
[AntSDR](https://www.microphase.cn/), [FUNcube Dongle](https://www.funcubedongle.com) and
[Aaronia](https://aaronia.com) provided hardware for development and testing.

Making a radio? Write to [contact@sdrmm.com](mailto:contact@sdrmm.com) to get it supported and tested.

## License

Copyright (C) 2026 Julian Haag.

Licensed under the [GNU Affero General Public License, version 3 or later](LICENSE).
Contributions need a signed [CLA](CLA.md), see [CONTRIBUTING.md](CONTRIBUTING.md).
Need a commercial license or custom work? Write to [contact@sdrmm.com](mailto:contact@sdrmm.com).
[Third-party notices](THIRD_PARTY_NOTICES.md) and license texts are also available in the app's
About panel.
