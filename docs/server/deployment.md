---
title: Deployment
description: Run SDRmm headless with Docker Compose or systemd, including USB and SDRplay passthrough.
---

## Docker Compose

```sh
git clone https://github.com/Newspicel/sdrmm.git
cd sdrmm
docker compose pull
docker compose up -d
```

Open `https://<host>:8080`. Read the generated token with `docker compose exec sdrmm cat /data/access-token`. Back up the `sdrmm-data` volume (`/data`). [Plugins](../develop/plugins.md) go in `/data/plugins`. Images: `ghcr.io/newspicel/sdrmm` (`:latest`, `:<major>.<minor>`, `:nightly`).

- **Token and tunnel:** set `SDRMM_TOKEN=...` (and `SDRMM_NO_TLS=1` behind a [tunnel](tunnels.md)) in `.env`.
- **TLS and WebTransport:** pass `--tls-name <host>` or mount PEM certs readable by UID `10001`; publish `8080:8080/udp` for WebTransport.

### USB devices

Default `docker-compose.yml` passes `/dev/bus/usb` and hotplug cgroup rules (`c 189:* rmw`). Match `group_add` to your host USB GID (`stat -c '%g %G %a' /dev/bus/usb/*/*`; typically `46` for `plugdev`, or `"0"` without udev rules).

### Thread priority

`ulimits: nice: 30` (`--ulimit nice=30` with `docker run`) lets the radio threads run ahead of the rest. Rootless Docker or Podman may refuse to start with it: remove it there.

<details>
<summary>Extra SoapySDR modules in Docker</summary>

The image includes bladeRF, LimeSDR, and SoapyRemote. Extend it for others:

```dockerfile
FROM ghcr.io/newspicel/sdrmm:latest
USER root
RUN apt-get update && apt-get install -y --no-install-recommends soapysdr-module-audio && rm -rf /var/lib/apt/lists/*
USER sdrmm
```

</details>

### SDRplay receivers

Run `sdrplay_apiService` on the host, mount the library, and enable `ipc: host` (exposes host shared memory; trusted images only):

```yaml
volumes:
  - sdrmm-data:/data
  - /usr/local/lib/libsdrplay_api.so.3:/usr/local/lib/libsdrplay_api.so.3:ro
ipc: host
```

## Small machines

Measured on an Apple M4 Max; on a small machine read the ratios, not the totals.

- **Sample rate:** a radio at 20 MS/s costs three times one at 2.4 MS/s, and the CPU also does the spectrum where there is no GPU.
- **Scope:** a watched Scope costs about nine times the bare radio. Close views you do not need; decoders and recordings go on.
- **Channels:** one WFM channel costs about as much as two NFM or DMR channels.
- **Memory:** 48 MiB idle, about 70 MiB with one radio and 100 MiB with eight channels. A loaded speech model adds about 250 MiB, plus 1.3 GB of file cache the system can take back.
- **Own builds:** [leave out](../develop/building.md#build-and-run) the radios you do not have: `cargo build --release -p sdrmm --no-default-features --features rtlsdr`.

## As a system service

The APT and DNF `sdrmm` packages ship a systemd unit:

```sh
sudo apt install sdrmm   # or: sudo dnf install sdrmm
sudo systemctl enable --now sdrmm
sudo cat /var/lib/sdrmm/access-token
```

The unit sets `LimitNICE=-10` so the radio threads can run ahead of the rest. Serves `https://<host>:8080` as user `sdrmm` (groups `plugdev`, `dialout`, `render`) with data in `/var/lib/sdrmm`. Customize flags with `sudo systemctl edit sdrmm`.

On other systems, run under a non-root user with USB group access and absolute paths, stopping with `SIGTERM` so recordings finalize:

```sh
/usr/local/bin/sdrmm --bind 0.0.0.0:8080 --db /var/lib/sdrmm/sdrmm.db --recordings-dir /var/lib/sdrmm/recordings
```
