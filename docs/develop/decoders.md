---
title: Built-in decoders
description: Add a built-in decoder module in sdrmm-channels with registration, fixture, and codegen.
---

A built-in decoder is a single module in `crates/channels/src`. Nothing outside it names the decoder. Use `dtmf.rs` as a template.

## Steps

1. **Module:** add `<name>.rs` and `mod <name>;` in `lib.rs` with the settings struct (`sdrmm_wire::DecoderSettings` + `TYPE_ID`), event payloads (`EventPayload`), `ChannelDescriptor`, channel (`NativeChannel` + `Channel`), and `<name>_decoder()` returning `Native::new::<Channel>(..)` with `.filter`, `.form`, `.kinds`, and `.signatures`.
2. **Shared code:** put reusable primitives in `sdrmm-dsp` and reusable sync/FEC/framing in `sdrmm-modem`.
3. **Register:** add `<name>::<name>_decoder` to `built_in!` in `builtin.rs` (order sets palette order).
4. **Fixture:** add `<name>/fixture.rs` (`#[cfg(test)] pub(crate) mod fixture;`) returning a `Positive` (`reads(&[..])` + `.hearing(..)` via `Fixture::new(params, iq).heard()`). `built_in!` generates `builtin::positive::<name>_decoder`.
5. **Codegen:** run `cargo xtask codegen` to update `openapi.json`, `web/src/generated/`, `docs/operate/decoders.md`, and `site/src/data/modes.json`. Forms and views generate from the registry.
6. **Test:** `cargo nextest run -p sdrmm-channels <name>`.
