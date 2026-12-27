---
title: Plugins
description: Write WebAssembly decoder, encoder, and array processor plugins in Rust with hot reload.
---

Drop a `.wasm` file into `--plugins-dir` (default `<data>/sdrmm/plugins`). The folder is hot-watched: rebuilt plugins reload live while keeping active channels, wires, and settings intact. Compiled modules cache in the user cache dir. For C, Zig, Go, or AssemblyScript, see [Plugin ABI](plugin-abi.md). For radio drivers, see [Device plugins](device-plugins.md).

## Quick start (Rust)

```sh
cargo install cargo-generate
cargo generate --git https://github.com/newspicel/sdrmm --tag v2.5.3 crates/plugin-example \
  --name my-plugin --define sdrmm_tag=v2.5.3
cd my-plugin
cargo build --target wasm32-unknown-unknown --release
cp target/wasm32-unknown-unknown/release/my_plugin.wasm ~/Library/Application\ Support/sdrmm/plugins/
```

Or depend on `sdrmm-plugin = { git = "https://github.com/newspicel/sdrmm", tag = "v2.5.3" }` in a `cdylib` crate.

## SDK traits

`sdrmm-plugin` re-exports `sdrmm-decoder`. Implement `Plugin` (`decoder()`, `encoder()`, `processor()`, `kinds()`) and call `export!` once:

- **Decoders:** implement `Channel` + `NativeChannel` and declare band, `FilterSpec`, rates, `form()`, `home()`, `kinds()`, `feeds()`, `tune()`, and `signatures()` via `Native`. Frontend UI renders from the manifest (trunking plugins are not supported).
- **Encoders:** implement `Modulator` + `NativeModulator` + `NativeEncoder` (width, form, composer, optional `masked` emission mask). Plugin encoders cannot declare `answers`.
- **Array processors:** implement `array::ArrayProcessor` + `array::Settings` and call `export_processor!(Plugin, Processor, Settings)` (bearing, steer, lane, surface, action ports supported; position/track refused).

## ABI, speed, and safety

- **ABI v6:** incompatible builds are refused until recompiled against the current SDK.
- **Native kernels:** `sdrmm_plugin::kernels` runs host FIR, FFT, and fractional resamplers on guest memory (and in-process under `cargo test`).
- **Isolation:** per-call time budget and 256 MiB memory cap. Runaway plugins stop only their own channel. Plugins are crash-isolated, not security-sandboxed; load trusted code only.
