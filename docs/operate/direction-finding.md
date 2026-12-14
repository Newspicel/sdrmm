---
title: Direction finding
description: Compute live bearings from an Array, steer a Beamformer, and triangulate emitters on Map.
---

```patch
[tool] Array : Calibrated UCA/ULA
[tool] Direction finder : Capon / MUSIC
[tool] Beamformer : Steered listening
[tool] Triangulation : Multi-bearing fix
[output] Map : Rays, heat & ellipse

Array --array--> Direction finder
Array --array--> Beamformer
Direction finder --bearing--> Beamformer
Direction finder --events--> Triangulation
Direction finder --events--> Map
Triangulation --events--> Map
```

## Direction finder

Wire a [calibrated Array](arrays.md#calibrate) (with GPS `position`) → **Direction finder**, set **Offset** and **Width**, and pick a **Method**:

- **Bartlett:** robust beam scan.
- **Capon:** sharper beam scan.
- **MUSIC:** resolves close emitters.
- **Root-MUSIC / ESPRIT:** grid-free (ULA or UCA only).

**Sources** auto-counts emitters or takes a fixed count; **More** adds multipath **Smooth** and **Yaw gate**. Wire `bearing` → [Beamformer](arrays.md#beamformer) `steer` to listen along the bearing.

<details>
<summary>Status indicators</summary>

| Chip | Meaning |
|---|---|
| `Squelch` | Peak below squelch threshold |
| `No heading` / `No position` | Missing GPS or heading on Array |
| `Aliased` / `Mode alias` | Element spacing > λ/2 or too high for UCA phase modes |
| `Mirror` | ULA front/back ambiguity (choose **Side**) |
| `Rotating` | Exceeded **Yaw gate** (blocks skipped) |
| `Singular` / `Table off` / `Stale` | Covariance failed, outside cal table, or 3 missed reports |

</details>

## Triangulate

Wire `events` from one or more Direction finders, a [Signal hunt](finding-signals.md#sweep-for-a-bearing) sweep, or any origin-bearing source (e.g. VOR) to **Triangulation**, and wire both to **Map** for rays, heat layer, fix, and 1-sigma ellipse.

- **Method:** **Grid** accumulates bearings on a fading grid for multiple emitters. **Lines** intersects each station's latest bearing (held 30 s) on the globe for distant stations or VOR position fixes.
- **Align:** estimates a fixed mount heading offset once a loop or crossing constrains it.
- **Fade:** ages older bearings (**Auto** picks Fixed/Moving, or **Set** half-life). **Min conf** and **Emitters** filter noise and limit targets.
- **Guidance:** wire vehicle GPS to `position` (`Drive across` / `Drive at it`; **Guide** Auto/Direct/Off, **Probe** cross distance). In a car with a [phone](phones.md), bearings pause during turns and down-weight sudden fades.
