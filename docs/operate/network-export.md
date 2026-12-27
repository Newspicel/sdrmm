---
title: Network export
description: Stream raw IQ, rtl_tcp, MPEG-TS video, ADS-B Beast, AIS NMEA, and forward events to webhooks, Matrix, MQTT, databases, files, or TUN.
---

> [!WARNING]
> Network IQ and Feed listeners bypass the server token and TLS. Bind `127.0.0.1` or use only on trusted networks.

```patch
[source] Device : Radio
[output] Network IQ : UDP, TCP, or rtl_tcp
[channel] ADS-B : 1090 MHz
[output] Event output : Beast, AIS NMEA, MQTT, DB, Webhook

Device --iq--> Network IQ
Device --iq--> ADS-B
ADS-B --events--> Event output
```

## Raw IQ and `rtl_tcp`

Wire `Device iq` or channel `baseband` → **Network IQ** (locks sample rate; raw interleaved `I, Q`, no header):

| Mode / format | Details |
|---|---|
| `cf32_le` / `ci16_le` / `cu8` | 8 / 4 / 2 bytes per I/Q pair |
| **UDP datagrams** | Max 1,400 B payload, header `None` in GNU Radio UDP Source |
| **TCP stream** | Connects out to your listener; slow consumers error out |
| **`rtl_tcp` server** | Default `127.0.0.1:1234`, max 8 clients (no remote retune). Example: `rtl_433 -d rtl_tcp:127.0.0.1:1234 -s 1024000 -f 433920000 -F json` |

## Video

Wire channel `video` (and optional `audio`) → **Stream out**. Outputs MPEG-TS with MPEG-2 video (25 fps, up to 1920×1080) and MP2 audio:

| Transport | Details |
|---|---|
| **HTTP** | Open the node's URL in VLC, mpv, ffmpeg, or OBS. Encodes only while watched. |
| **UDP** | 7 TS packets per datagram to `host:port` (unicast or multicast). Open `udp://@:5004`. |
| **RTP** | Same with RTP header (payload type 33). Open `rtp://@:5004`. |

## Feeds

Wire `events` → **Event output → Feed**, pick a format, and open the server (TCP, max 16 clients):

| Format | Default | Sends |
|---|---|---|
| **Beast** | `127.0.0.1:30005` | Mode S frames with 12 MHz timestamps; one ADS-B channel per output |
| **AIS NMEA** | `127.0.0.1:10110` | `!AIVDM` sentences; both AIS channels can share one output |

In OpenCPN, add a TCP network connection to that address and port. For a plotter on another machine, listen on `0.0.0.0:10110`.

## Webhooks, Matrix, and MQTT

Wire `events` → **Event output** (messages truncate at 1,900 chars; rate limits retry 4×, outages for about 30 s):

- **Webhook JSON / Discord:** HTTP POST JSON, or Discord message with call audio.
- **Matrix:** room message with call audio (requires **Token** login).
- **MQTT:** QoS 1 JSON to `mqtt://` or `mqtts://`.
- **Notification:** desktop OS alert.

## Databases and files

- **PostgreSQL:** creates `sdrmm_events` with `jsonb` payload; non-local hosts require TLS unless `?sslmode=disable`.
- **InfluxDB v2/v3:** one point per event (measurement = event kind).
- **CSV / Text file:** appends under `Recordings/events/` (CSV escapes leading formula chars with `'`).

A retry after a lost answer can store or send an event twice (not on InfluxDB or Matrix).

### Accounts

Webhook, Matrix, MQTT, PostgreSQL, and InfluxDB credentials live in **Library → Accounts** (server-wide, never exported). Nodes store only the room, topic, table, or bucket.

## IP data

For DAB IP, DVB-S2 GSE, and ATSC 3.0 IP packets, wire `events` → **Event output → Network interface** to create a TUN device: **Linux** needs `CAP_NET_ADMIN`, **macOS** needs `utun` access (`utun8`), **Windows** needs Admin plus `wintun.dll` beside the binary.
