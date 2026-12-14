---
title: HTTPS tunnels
description: Expose SDRmm over HTTPS without opening router ports using Tailscale Serve or Cloudflare Tunnel.
---

## Prepare SDRmm

Bind loopback on plain HTTP with a token (in Docker, publish `127.0.0.1:8080:8080`, set `SDRMM_NO_TLS=1` and `SDRMM_TOKEN` in `.env`, and run the tunnel on the host):

```sh
export SDRMM_TOKEN='replace-with-a-long-random-secret'
sdrmm --bind 127.0.0.1:8080
```

## Tailscale

Enable **MagicDNS** and **HTTPS Certificates** in the Tailscale admin console, then run:

```sh
tailscale serve --bg --https=443 http://127.0.0.1:8080
```

Open `https://<machine>.<tailnet>.ts.net` and enter your token. Stop with `tailscale serve --bg --https=443 off`.

## Cloudflare Tunnel

1. **Zero Trust → Access → Applications:** create a **Self-hosted** app for `radio.example.com` (no path) with an **Allow** policy first (a tunnel without Access is public).
2. **Networking → Tunnels:** install `cloudflared` on the SDRmm host and route `radio.example.com` (no path) to `http://127.0.0.1:8080`.
3. Enable Cloudflare **WebSockets**. Open `https://radio.example.com`, pass Access login, and enter your token.

Verify `/api/ws` connects in DevTools and that a private window requires Access login.
