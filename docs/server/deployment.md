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

## As a system service

The APT and DNF `sdrmm` packages ship a systemd unit:

```sh
sudo apt install sdrmm   # or: sudo dnf install sdrmm
sudo systemctl enable --now sdrmm
sudo cat /var/lib/sdrmm/access-token
```

Serves `https://<host>:8080` as user `sdrmm` (groups `plugdev`, `dialout`, `render`) with data in `/var/lib/sdrmm`. Customize flags with `sudo systemctl edit sdrmm`.

On other systems, run under a non-root user with USB group access and absolute paths, stopping with `SIGTERM` so recordings finalize:

```sh
/usr/local/bin/sdrmm --bind 0.0.0.0:8080 --db /var/lib/sdrmm/sdrmm.db --recordings-dir /var/lib/sdrmm/recordings
```
