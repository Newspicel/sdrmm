---
title: Device plugins
description: Write a native radio driver plugin that loads beside built-in drivers.
---

A device plugin is a native dynamic library (`.so`, `.dylib`, `.dll`) placed in `--plugins-dir` (default `<data>/sdrmm/plugins`). Plugins load at startup; restart to reload.

## Quick start

Copy `crates/device-plugin-example`, then:

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
sdrmm-device-plugin = { git = "https://github.com/newspicel/sdrmm", rev = "<rev>" }
```

```rust
use sdrmm_device_plugin::{DeviceDriver, export_driver};

export_driver!(MyDriver::default());
```

```sh
cargo build --release
cp target/release/libmy_radio.so ~/.local/share/sdrmm/plugins/
```

## Driver traits

Plugins implement `DeviceDriver`, `SdrDevice`, and `TxStream` from `sdrmm_device_plugin::device` (`sdrmm-device`):

- **`id()`:** backend ID, 1–31 chars (`a-z`, `0-9`, `_`, `-`), unique across built-ins and plugins.
- **`spec()`:** label, reach (`Local` / `Network`), address hint, replaced Soapy module, and USB IDs (used by UI, doctor, and permission checks).
- A plugin overrides a built-in driver when both match the same radio.

## Boundary and ABI

- Control calls pass wire-type JSON; samples pass by pointer and length without copying.
- Panics are caught at every call and converted to device errors (stream thread panics fail that stream).
- `tracing` logs forward to the server log.
- Native plugins run with server privileges; load trusted code only.
- The device ABI versions independently; plugins only need rebuilding when it changes. `sdrmm --doctor` lists loaded plugins and load errors.

## Benchmark throughput

```sh
sdrmm device-bench <backend>:<key> --seconds 30
```

Streams at full rate and reports throughput, lost samples, and gaps.
