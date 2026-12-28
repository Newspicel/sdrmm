---
title: Troubleshooting
description: Fixes for radios, silent audio, blank windows, drops, tokens, and recordings.
---

Run `sdrmm --doctor` or click **Check hardware** on an empty Device.

## Page does not open or token fails

- Check the `SDRmm ready` port in logs; desktop app is loopback-only (use `sdrmm --bind 0.0.0.0:8080` for LAN).
- Non-loopback binds serve `https://` (accept the self-signed cert once). Reverse proxies must mount at `/` (no path prefix).
- `Host not allowed`: open servers restrict `Host` headers; connect by IP or set a [token](../server/configuration.md#token). API clients send `Authorization: Bearer <token>`.

## AppImage squashfuse or `(null) compression` errors

AppImageLauncher 2.x cannot read zstd AppImages. Upgrade to 3.x, uninstall it, or run:

```sh
./sdrmm-app_*.AppImage --appimage-extract-and-run
```

## Blank window or missing waterfall

Disable the GPU if its driver breaks rendering; the waterfall then draws on the CPU:

```sh
sdrmm-app --disable-gpu                    # Linux
open -a SDRmm --args --disable-gpu         # macOS
```

Alternatively, run the [portable server](../start/install.md#portable-server) on `127.0.0.1:8080` in a browser.

## A radio is missing

1. Confirm OS detection (`lsusb`, System Information, Device Manager) and close other SDR apps.
2. Run `sdrmm --doctor` to check missing libraries or Linux udev/`plugdev` permissions (Docker: [`group_add`](../server/deployment.md#usb-devices)).
3. **SoapySDR:** run `SoapySDRUtil --find` and match core 0.8/0.9.
4. **Vendor APIs:** SDRplay needs API 3.15+ and `sdrplay_apiService`; Aaronia needs RTSA-Suite PRO closed (and `setup_udev.sh` on Linux); Tektronix needs RSA API with SignalVu-PC closed; Signal Hound needs Spike closed.
5. **Stays disconnected:** click **Open radio**, **Start**, or **Forget radio** to pick another unit.

## Spectrum works, but audio is silent

- Wire channel `audio` → **Speaker**, press Play, and click **Resume audio** if shown.
- Move squelch far left, verify the channel is inside the Device span, and check Speaker **Out** and OS mute.
- Audio stuttering over plain `http://` LAN resolves over `https://` or `localhost`.

## No decodes, drops, or missing recordings

- **No decodes:** verify signal on Scope, wiring (`Decoder log`, `Readout`, `Map`), gain/clipping, and [Catalog](../operate/decoders.md#catalog) status.
- **Drops:** lower sample rate, close unused views, build with `--release`, use wired Ethernet for network radios, give 20 MS/s HackRF its own USB bus. On Linux from a shell, add `@audio - nice -10` to `/etc/security/limits.conf` and join `audio`; that file does not reach a service or container, where `LimitNICE=-10` or `--ulimit nice=30` does (the shipped unit and Compose file set them).
- **Missing recordings:** check `--recordings-dir` permissions (Docker `/data/recordings`), click **Stop** to finalize metadata, and confirm `.sigmf-meta` + `.sigmf-data` pairs.
