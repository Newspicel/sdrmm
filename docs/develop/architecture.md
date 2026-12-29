---
title: Architecture
description: Crate boundaries, single-source wire types, control vs DSP planes, arrays, and auto placement.
---

Desktop (`apps/desktop`, CEF) and server (`apps/sdrmm`) run the same Rust engine and React UI:

```text
React client <-> REST / WS / WebTransport / MCP <-> Control plane (HTTP, SQLite, graph)
                                                          | lock-free commands
Radio / network / SigMF -> DSP plane (no locks/alloc/async) -> Opus, JPEG, FFT, JSON events
```

## Crate boundaries

Enforced by `cargo xtask check`:

| Layer | Crates | Allowed internal deps |
|---|---|---|
| Primitives | `dsp`, `crypto`, `voicechat` | None (`dsp` has zero I/O) |
| Algorithms | `modem`, `codec`, `aviation`, `orbit` | `dsp` only |
| Wire & API | `wire`, `decoder`, `media` | `decoder` → `dsp`, `modem`, `codec`, `wire`; `media` → `decoder`, `modem`, `codec` |
| Built-ins | `channels`, `array` | `channels` → `dsp`, `modem`, `codec`, `crypto`, `aviation`, `decoder`, `media`, `wire`; `array` → `dsp`, `modem`, `decoder`, `wire` |
| Plugins | `plugin-sdk`, `plugins`, `plugin-example` | WASM host and guest SDK |
| Devices | `device`, `device-*`, `usb-stream`, `serial`, `iqlink*`, `dvsi` | Never depend on `channels`, `engine`, or `server` |
| Runtime | `recorder`, `tools`, `cps`, `engine`, `server` | Full orchestration |
| Companion | `mobile-core` | `wire` only |
| Web programmer | `cps-web` | `cps`, `serial`, `wire` (WASM for [cps.sdrmm.com](https://cps.sdrmm.com)) |

Nothing outside `sdrmm-channels` names a decoder ([Built-in decoders](decoders.md)); nothing outside `sdrmm-array` names a processor. Engine, server, and UI read metadata, forms, and presenters from the registries.

## Invariants

- **One source of truth:** `crates/wire` owns all DTOs, settings, events, and patch types; OpenAPI, TypeScript types, `wires.md`, and `modes.json` generate from it.
- **Control vs DSP:** DSP receives settings via lock-free command queues and publishes via bounded snapshots and preallocated SPSC pools. Queues are bounded; drops and faults surface explicitly.
- **Arrays:** capture blocks carry sample index and timestamp. Arrays wake lane taps, align/calibrate with one filter per lane, and expose processor lane outputs (`beam`, `wide`) as virtual lanes. Arrays never open hardware directly.
- **Auto placement:** branch-and-bound solver (50 ms / 100k node cap) maximizes covered channels across Devices. Exhaustive check: `cargo test -p sdrmm-engine --lib compares_realistic_sizes -- --ignored --nocapture`.
- **ETSI tables:** DAB, DVB-S/S2/S2X, DVB-T/T2, GSE, and DRM tables live in `crates/modem` and `crates/channels`. The nightly `etsi` job checks only the DVB-S2/S2X and DVB-T/T2 ones against the ETSI PDFs (`crates/modem-test-support/scripts/`).
