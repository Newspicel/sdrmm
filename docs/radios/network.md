---
title: Network and virtual sources
description: Connect rtl_tcp, SpyServer, SDRconnect, KiwiSDR, IQ streams, SigMF recordings, and the signal generator.
---

## Connect a network radio

On an empty Device node, open **Network**, choose **Via**, and enter `host:port` (bookmark icon saves addresses):

| Protocol | Default port |
|---|---:|
| `rtl_tcp` | 1234 |
| SpyServer | 5555 |
| SDRconnect | 5454 |
| KiwiSDR | 8073 |
| IQ stream | 12000 |
| AntSDR / Pluto | 30431 |
| ESP-SDR | 80 |

If the link cannot keep up, **Lost** climbs; lower sample rate or use wired Ethernet.

## SDRconnect

Reaches an SDRplay RSP via [SDRconnect](https://www.sdrplay.com/sdrconnect/) WebSocket API (`SDRconnect_headless --websocket_port=5454`) without local SDRplay API. Append `/secondary` for RSPduo's second tuner.

- **LNA** counts LNA states (lower number = more gain; no IF gain). Also exposes Device VFO, Filter, Receiver selector, Network mode, Device profile, and remote Recording.

> [!WARNING]
> SDRconnect uses unencrypted `ws://`. Use only on a trusted LAN or through a tunnel.

## KiwiSDR

Paste any `http://` or `https://` URL from [rx.kiwisdr.com](http://rx.kiwisdr.com/) (or `password@host:8073` for private/unlocked Kiwis). Streams 12 or 20 kHz across 0–30 MHz for SSB, CW, AM, and narrowband modes. Stops without reconnecting when kicked or time-limited; retries ordinary network drops.

## IQ stream

Takes IQ samples another program sends, on this computer or another. Receive only: the sender has the receiver.

| Address | Stream |
|---|---|
| `host:port` | TCP, SDRmm connects to the sender |
| `udp://0.0.0.0:port` | UDP, SDRmm listens: every interface, one address of this computer, or a multicast group |

**With a header** (automatic): each packet starts with 36 bytes, little endian. Over UDP a datagram is one packet.

| Offset | Type | Meaning |
|---:|---|---|
| 0 | u32 | packet size in bytes, header included |
| 4 | u32 | sequence number |
| 8 | u32 | sample rate, Hz |
| 12 | u32 | bandwidth, Hz |
| 16 | u32 | centre, Hz, low 32 bits |
| 20 | u64 | time of the first sample, ns since 1970 |
| 28 | u32 | centre, bits 32 to 47 in the upper 16 bits |
| 32 | u32 | low byte: bits per I and per Q, 8, 16 (half float) or 32 (float) |
| 36 | f32 | 8-bit only: the signed bytes are divided by this |

Up to 20 000 pairs per packet. The Device follows the stream's centre and rate; when the sender moves, the stream reopens there. A missing sequence number counts as **Lost**. Over UDP one sender is heard at a time, and late or repeated datagrams are left out.

**Without a header:** name the samples and the rate in the address, `host:port?samples=cs16&rate=2000000`. `samples` is `cu8`, `cs8`, `cs16`, `cs16be`, `cf32` or `cf32be`; `&skip=12` leaves bytes out in front of the connection or of every datagram. Set the Device's frequency to the sender's: nothing in the stream says it, and loss cannot be seen.

**GAIN** is a factor on the samples, 0 to 140 dB.

A link that delivers in bursts (VPN, Wi-Fi) is smoothed: after a stall the stream is held back by one and a half times its length, up to 2 s, so the next one passes unheard.

> [!NOTE]
> A 15 MS/s stream of 8-bit samples is 240 Mbit/s. Over Wi-Fi or a VPN prefer TCP for wide streams.

## Other sources

- **Recording tab:** replays a [SigMF recording](../operate/recording.md#play-a-recording) with seek and recorded GPS output.
- **Virtual tab:** built-in signal generator (tone, FM, LoRa, BSS, DVB-T, ATV, PER, noise figure, VLF). Debug builds also list [synthetic array/TX radios](../develop/building.md#test-without-a-radio).
