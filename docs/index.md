---
title: SDRmm Docs
description: Wire a radio, channels, and displays in Patch view, then pin daily controls to Rack view.
---

One Rust server talks to the radio and runs all DSP. The desktop app and browser UI share the same live workspace:

- **Desktop:** the [desktop app](start/install.md#desktop-app) starts a local loopback server.
- **Remote:** run the [portable server](start/install.md#portable-server) or [Docker container](server/deployment.md#docker-compose) by the antenna. Raw IQ stays on the server; only audio, events, and display frames cross the network.
