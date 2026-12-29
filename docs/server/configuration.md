---
title: Configuration and security
description: CLI flags, environment variables, bearer tokens, HTTPS, WebTransport, and reverse proxies.
---

Default bind is `127.0.0.1:8080` (HTTP, no auth). Non-loopback binds automatically enable a [token](#token) and [HTTPS](#https-and-webtransport).

## Options

| Flag | Env var | Default | Purpose |
|---|---|---|---|
| `--bind <ADDR>` | | `127.0.0.1:8080` | Listen address |
| `--db <PATH>` | | `<data>/sdrmm/sdrmm.db` | SQLite database (`~/.local/share`, `~/Library/Application Support`, `%APPDATA%`) |
| `--recordings-dir <PATH>` | | `<data>/sdrmm/recordings` | Recordings directory |
| `--plugins-dir <PATH>` | | `<data>/sdrmm/plugins` | [Plugins](../develop/plugins.md) directory |
| `--token <TOKEN>` | `SDRMM_TOKEN` | Auto on network bind | Shared bearer token |
| `--no-auth` | `SDRMM_NO_AUTH` | Off | Disable auth on network bind (trusted LAN only) |
| `--oidc-issuer` etc. | `SDRMM_OIDC_*` | Off | [Sign-in and roles](sign-in.md) |
| `--tls-cert`, `--tls-key` | | None | PEM cert chain and key (paired) |
| `--tls-self-signed` | | Auto on network bind | Managed self-signed cert |
| `--tls-name <NAME>` | `SDRMM_TLS_NAMES` | Auto IPs + `<host>.local` | Extra SANs (repeatable or comma-separated) |
| `--no-tls` | `SDRMM_NO_TLS` | Off | Plain HTTP on network bind (behind proxy/tunnel) |
| `--dev-cors` | | Off | Allow dev frontend origin |
| `--doctor`, `--doctor-rates` | | | Print diagnostics or probe sample rates and exit |

Subcommand: `sdrmm phone [--name <label>] [--db <path>] [--plain]` prints a pairing QR.

## Token

Set `SDRMM_TOKEN` or let a network bind generate `access-token` beside `sdrmm.db`. API callers pass `Authorization: Bearer <token>` (WS and downloads also accept `?token=...`). Open servers (`--no-auth`) reject unknown `Host` headers (only IPs, `localhost`, `--tls-name`, and `<host>.local` pass).

Every route requires a token or [signed-in session](sign-in.md) except the UI shell, `/api/auth/*`, `/api/status`, `/api/about`, `/api/openapi.json`, `/api/docs`, and, over HTTPS only, `/api/phones/pair`.

## HTTPS and WebTransport

- Non-loopback binds serve HTTPS and redirect `http://` → `https://`. Self-signed certs live in `tls/` (397-day validity, auto-renewed with same keypair). Set `--tls-name` behind NAT or in Docker.
- Direct HTTPS enables **WebTransport on the same UDP port** (open UDP in firewall for lower-latency Chromium audio/video; falls back to WebSocket).

## Backups, logs, and reverse proxies

- **Backups:** stop `sdrmm` (or use SQLite backup) and copy `sdrmm.db`, `tls/`, `access-token`, `server-pins`, and `--recordings-dir`.
- **Logs:** default `info,sdrmm=debug`; override via `RUST_LOG`.
- **Reverse proxy:** bind loopback (or `--no-tls` behind a firewall), set a token, serve at root `/` (no path prefix), preserve `Host`, and proxy WebSocket `/api/ws` and `/mcp`.
