---
title: Propagation map
description: Map FT8, FT4, and WSPR openings with live MUF bounds and ionosonde overlays.
---

Wire `events` from FT8, FT4, or WSPR channels plus station **GPS position** to **Propagation map**. Preloads the last 6 hours of logged decodes (grid-less messages are ignored).

- **Activity:** heard stations per grid square weighted by count and **Half-life** (5 min–12 h, default 30 min).
- **MUF:** lower bound scaled to a 3,000 km hop (`MUF(3000) >= f * M(3000) / M(D / hops)`). Excludes paths < 500 km; set **Height** to `300 km` (F2) or `110 km` (sporadic E).
- **Paths:** great-circle arcs per grid and band (off by default).
- **Ionosondes:** overlays GIRO/INGV soundings from [prop.kc2g.com](https://prop.kc2g.com/) (15 min cache) within 3,000 km.
