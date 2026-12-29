---
title: Build and test
description: Prerequisites, local dev loop, feature flags, xtask commands, and codegen.
---

## Build and run

Requires Rust `1.100.1` (`rust-toolchain.toml`), Node `26`, pnpm `12`, Python 3.12+, C/C++, Clang/libclang, CMake, GNU Make, and NASM (SoapySDR loads at runtime; no dev headers needed):

```sh
sudo apt-get install -y build-essential cmake clang libclang-dev python3 nasm   # Debian / Ubuntu
brew install cmake python nasm                                                  # macOS
```

```sh
git clone https://github.com/Newspicel/sdrmm.git
cd sdrmm
python3 scripts/build-media.py          # builds FFmpeg 9.0.2 + fdk-aac into .media/
pnpm --dir web install --frozen-lockfile
pnpm --dir web build
cargo run -p sdrmm                      # http://localhost:8080
```

Hot reload (`http://localhost:5173` proxying `:8080`): `cargo xtask dev --watch`.

<details>
<summary>Windows notes and feature flags</summary>

- **Windows:** build in Visual Studio Developer Shell with LLVM and MSYS2 Make (`.github/actions/rust`); set `MEDIA_SHELL_BIN` (`bash`/`make`/`clang-cl`) and `LIBCLANG_PATH`. ARM64 builds codecs without asm.
- **Features:** default enables `soapy`, `sdrplay`, `aaronia`, `tektronix`, `signalhound`, `cr8`, `rtlsdr`, `hackrf`, `airspy`, `airspyhf`, `funcube`, `espsdr`, `ad936x`, `net-client`, `gpu-fft`. Releases omit `cr8`; `dvsi` is opt-in.
  - `cargo run -p sdrmm --no-default-features` (recordings and signal generator only)
  - `cargo run -p sdrmm --no-default-features --features net-client` (network radios only)

</details>

The programmer site (cps.sdrmm.com) lands in `dist/cps`: `scripts/build-cps.sh`, or `scripts/build-cps.sh dev:cps` for hot reload. Workers Builds deploys it on each push to `main` that touches it.

## Test without a radio

Select **Virtual** on an empty Device for the signal generator. Debug builds also expose synthetic radios: `kraken5` (5-lane shared-clock + noise), `array4` (4-lane shared-LO + pilot), `dongle1`/`dongle2` (2-lane ULA), `band`, `quad`, `transceiver`, and `halfduplex` (bench scenes hear FM at 137° + echo at 250°).

## Checks and tasks

| Command | Does |
|---|---|
| `cargo xtask check` | Format, Clippy, web/site lint + tsc, crate rules, feature checks, codegen drift |
| `cargo xtask test` | Fixtures and Rust/web/site tests (requires `cargo-nextest`) |
| `cargo xtask smoke` | Playwright smoke against live `sdrmm` |
| `cargo xtask perf` | DSP, channel, and engine throughput/allocation gates |
| `cargo xtask audit` | RustSec via `cargo-deny` |
| `cargo xtask desktop [--run]` | Lint/test or run CEF desktop app (requires CMake + Ninja; Linux Chromium libs) |
| `cargo xtask sanitize` / `fuzz` | ASan+UBSan / libFuzzer targets |

## Generated files

| Changed | Run | Updates |
|---|---|---|
| Routes, wire types, catalog, decoders | `cargo xtask codegen` | `openapi.json`, `web/src/generated/`, `docs/reference/wires.md`, `docs/operate/decoders.md`, `site/src/data/modes.json` |
| Dependencies / bandplan / icon | `cargo xtask licenses` / `bandplan` / `icons` | Notices, bandplans, app/site icons |
| Demo scenes / screenshots | `pnpm --dir web demo:record` / `cargo xtask screenshots` | `site/public/demo/`, `assets/screenshots/`, `site/public/docs/screens/` |

<details>
<summary>Performance baselines and extra tasks</summary>

Record per-host (`<arch>-<os>`) baselines in release on an idle machine (or run the CI `Perf baseline` workflow):

```sh
export SDRMM_WRITE_BASELINES=1
cargo test -p sdrmm-modem-test-support --release -- --ignored --exact ber::perf::tests::write_perf_baseline
cargo test -p sdrmm-modem --release --test integration -- --ignored --test-threads=1 --skip compare_ perf_baseline
cargo test -p sdrmm-channels --release --test integration -- --ignored --exact channel_perf::write_perf_baseline
```

BER curves and limits tables in `crates/modem/baselines/` record the same way (`write_*` overwrites JSON; `measure_*_full` checks or writes if absent; use `robust_axis_row` for noisy rows).

Extra tasks: `cargo xtask excerpt`, `net-capture`, `replay`, `ber <entry>`, `ident-matrix`, `compare <dsp|decoders|apps>`. Packaging: [Releases](releases.md#desktop-bundles-and-auto-updates).

</details>
