---
title: Network and virtual sources
description: Connect rtl_tcp, SpyServer, SDRconnect, KiwiSDR, IQ streams, SigMF files, and the signal generator.
---

## Connect a network radio

On an empty Device node, open **Network**, pick **Via**, and enter `host:port` (bookmark icon saves addresses):

| Protocol | Default port |
|---|---:|
| `rtl_tcp` | 1234 |
| SpyServer | 5555 |
| SDRconnect | 5454 |
| KiwiSDR | 8073 |
| IQ stream | 12000 |
| AntSDR / Pluto | 30431 |
| ESP-SDR | 80 |

If **Lost** climbs, lower the sample rate or use wired Ethernet.

## SDRconnect

Connects to an SDRplay RSP over the [SDRconnect](https://www.sdrplay.com/sdrconnect/) WebSocket API (`SDRconnect_headless --websocket_port=5454`) without installing the local SDRplay API. Append `/secondary` for RSPduo's second tuner.

- **LNA** sets RF gain (right = more gain; SDRconnect counts its LNA states the other way; no IF gain). Exposes Device VFO, Filter, Receiver, Network mode, Device profile, and remote Recording.

**nRSP-ST:** needs firmware 1.0.23+. Enable the WebSocket API under streaming in nRSP Administrator, then enter `wss://user:password@host`. The first connection trusts the receiver's certificate; if it changes later, SDRmm refuses to connect until you remove the radio and add it again.

> [!WARNING]
> Without `wss://` the link is unencrypted. Use only on a trusted LAN or tunnel.

## KiwiSDR

Paste any `http://` or `https://` URL from [rx.kiwisdr.com](http://rx.kiwisdr.com/) (or `password@host:8073` for private receivers). Streams 12 or 20 kHz across 0–30 MHz for SSB, CW, AM, and narrowband modes. Retries network drops; stops without reconnecting when kicked or time-limited.

## IQ stream

Receives IQ samples sent by another program. Receive only.

| Address | Transport |
|---|---|
| `host:port` | TCP (SDRmm connects to sender) |
| `0.0.0.0:port?udp` | UDP (SDRmm listens on all interfaces, one local IP, or a multicast group) |

**With header** (auto-detected): each packet begins with a 36-byte little-endian header. Over UDP, one datagram is one packet.

| Offset | Type | Meaning |
|---:|---|---|
| 0 | u32 | Packet size in bytes (including header) |
| 4 | u32 | Sequence number |
| 8 | u32 | Sample rate (Hz) |
| 12 | u32 | Bandwidth (Hz) |
| 16 | u32 | Centre frequency, low 32 bits (Hz) |
| 20 | u64 | First sample timestamp (ns since 1970) |
| 28 | u32 | Centre frequency, bits 32–47 in upper 16 bits |
| 32 | u32 | Low byte: bits per I/Q component (`8`, `16` f16, or `32` f32) |
| 36 | f32 | 8-bit only: divisor for signed sample bytes |

Max 20,000 I/Q pairs per packet. The Device tracks stream centre and rate and reopens on changes. Missing sequence numbers increment **Lost**. UDP accepts one sender at a time and drops late or duplicate datagrams.

**Headerless:** specify format and rate in the URL, e.g. `host:port?samples=cs16&rate=2000000`. Valid `samples`: `cu8`, `cs8`, `cs16`, `cs16be`, `cf32`, `cf32be`. Optional `&skip=12` strips leading bytes per connection or datagram. Set the Device frequency manually; loss is not tracked.

**GAIN** scales incoming samples from 0 to 140 dB. Bursty links (Wi-Fi, VPN) buffer up to 2 s after a stall to smooth jitter.

> [!NOTE]
> 15 MS/s of 8-bit IQ is 240 Mbit/s. Use TCP for wide streams over Wi-Fi or VPN.

## Other sources

- **Recording:** plays a [SigMF recording](../operate/recording.md#play-a-recording) with seek and recorded GPS.
- **Virtual:** built-in signal generator (tone, FM, LoRa, BSS, DVB-T, ATV, PER, noise figure, VLF). Debug builds also expose [synthetic radios](../develop/building.md#test-without-a-radio).
