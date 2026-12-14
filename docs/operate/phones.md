---
title: Phones
description: Optional iOS and Android companion app for field missions, GPS/heading, CarPlay, and Android Auto.
---

Build from source ([iPhone](../develop/phone-apps.md#iphone), [Android](../develop/phone-apps.md#android)); **Demo → Try without a server** previews offline.

## Pair

Phones pin the server's self-signed TLS key directly (use LAN or a direct Tailscale IP; reverse-proxy tunnels are unsupported).

1. Enable **Library → Phones → Allow phones** (port `8443`, mDNS `_sdrmm._tcp`).
2. Click **Pair phone** (or run `sdrmm phone`), scan the QR or enter `host:port` and the 8-digit code, verify **Key**, and tap **Trust**.

Each phone receives a revocable token; 5 wrong codes cancel the pairing offer.

## Missions, GPS, and CarPlay / Android Auto

| Mission | Needs | Controls |
|---|---|---|
| Hunt | Signal hunt + channel | Level, Sweep, Mark, Clicks, Haptics |
| DF drive | Direction finder / Triangulation | Rose, map (rays/heat/ellipse), **Navigate**, Calibrate, Clear |
| Radar | Passive radar | Range-Doppler and tracks |
| Survey | Signal survey + GPS | Level-coloured trail |

Wire **GPS position → Phone** for fused compass, gyro, and GPS heading (set **Mount** / **Align with car** in phone Settings; grant **Allow always** location on iOS). **CarPlay** and **Android Auto** mirror active missions (sideloaded Android Auto: tap **Version** 10× → Developer settings → **Unknown sources**).
