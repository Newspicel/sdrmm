---
title: API and MCP
description: Control the live engine via REST, WebSocket, WebTransport, and MCP.
---

| Endpoint | Serves |
|---|---|
| `/api/docs`, `/api/openapi.json` | Swagger UI and OpenAPI schema (committed: [`openapi.json`](https://github.com/Newspicel/sdrmm/blob/main/openapi.json)) |
| `/api/ws` | WebSocket streams and JSON events |
| `/api/wt` | [WebTransport](#websocket-and-webtransport) over QUIC |
| `/mcp` | [MCP](#mcp) over streamable HTTP |

Send `Authorization: Bearer $SDRMM_TOKEN` when a [token](configuration.md#token) is enabled.

## REST

| Area | Routes |
|---|---|
| State & catalog | `/api/state`, `/api/devices`, `/api/saved-radios`, `/api/channeltypes`, `/api/patch/catalog`, `/api/clients` |
| Nodes & wiring | `/api/workspaces/active/nodes/{node}` (`channel`, `device`, `actions`), `/api/devices/network`, `/api/devices/serial`, `/api/patch/wiring` |
| Workspaces & setups | `/api/workspaces` (activate, apply, undo, redo, export, import, `resolved`), `/api/templates`, `/api/examples`, `/api/presets`, `/api/bookmarks` |
| Data & arrays | `/api/decoderlog`, `/api/recordings`, `/api/audiorecordings`, `/api/calls`, `/api/images`, `/api/arrays`, `/api/processors`, `/api/fusion`, `/api/survey`, `/api/missions` |
| Tools, ref & server | `/api/tools`, `/api/nanovna`, `/api/cps`, `/api/bandplan`, `/api/satellites`, `/api/ionosonde`, `/api/accounts`, `/api/auth`, `/api/phones`, `/api/status`, `/api/doctor`, `/api/transport` |

Errors return `{ error, detail?, code? }`. Workspace `PUT` merges older revisions, channel `PATCH` with `base` applies diffs, and `x-sdrmm-author` scopes undo/redo.

## WebSocket and WebTransport

- **WebSocket (`/api/ws`):** streams decoded records, node status, invalidations (refetch durable state via REST), collaboration (`Present`/`Point`/`DrawnFaces`), `PipelineHealth`, and binary spectrum/audio/video/IQ/symbol/surface frames (`ClientCommand` / `ServerEvent` in OpenAPI; see `web/src`).
- **WebTransport (`/api/wt`):** query `GET /api/transport` before connecting for UDP port and rotating `serverCertificateHashes`. Uses little-endian `u32` framing: bidirectional stream for JSON, unreliable datagrams for audio, server unidirectional streams per stream ID for binary frames.

## MCP

```bash
claude mcp add --transport http sdrmm http://localhost:8080/mcp --header "Authorization: Bearer $SDRMM_TOKEN"
```

| Job | Tools |
|---|---|
| Look | `overview`, `inspect`, `screenshot` |
| Find | `search` (nodes, decoders, radios, bands, recordings, satellites, API calls), `describe` |
| Build | `edit_canvas`, `arrange`, `history`, `open_workspace` |
| Operate | `tune`, `control`, `transmit` |
| Analyse | `spectrum`, `find_signals`, `query_log`, `listen` |
| Everything else | `read_api`, `call_api` reach the whole REST API |

- Needs the Operator role. `call_api` has the rights of the sign-in.
- `edit_canvas` applies all its steps or none, as one undo step. Nodes without a position land beside what they are wired to.
- `find_signals` retunes the radio while it sweeps, then puts it back.
- `transmit` radiates. Have your client ask before it runs.
- How-to guides are prompts, and `guide:` refs in `describe`.
