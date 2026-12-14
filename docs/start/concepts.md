---
title: Nodes and wires
description: Patch and Rack views, typed ports, auto-tuned Devices, and live edits.
---

Every signal and control path is a wire. The graph is a live **workspace** on the server shared by all connected clients.

<div class="shots">
  <figure>
    <img src="/docs/screens/patch-dark.png" alt="Patch view showing wired nodes" loading="lazy" />
    <figcaption><strong>Patch</strong></figcaption>
  </figure>
  <figure>
    <img src="/docs/screens/rack-dark.png" alt="Rack view showing pinned daily controls" loading="lazy" />
    <figcaption><strong>Rack</strong> (<code>p</code> to pin, <code>v</code> to switch)</figcaption>
  </figure>
</div>

## Ports

Wires connect outputs to inputs of the same type; mismatches are rejected. Full port contracts live in [Wires](../reference/wires.md).

| Port | Carries | Common targets |
|---|---|---|
| `iq` | Raw radio samples | Channel, Scope, Recorder |
| `baseband` | Filtered channel IQ | Recorder, Network IQ, Transmitter |
| `audio` | Sound | Speaker, Audio recorder, Encoder |
| `events` | Decoded frames and call clips | Readout, Decoder log, Map, Event output |
| `video` | Video and still images | Video |
| `control` | Tune, point, and run commands | Channel, Device, Recorder, Rotator |
| `position` | Station location and heading | Map, Array, Satellite, Channel |
| `array` | Aligned antenna lanes | Direction finder, Beamformer, Passive radar |
| `bearing` | Live bearing | Beamformer |
| `pointing` | Antenna azimuth and elevation | Spectrometer |
| `transmit` | Transmit baseband | Device, Transmit array |

Double-click or right-click the canvas to add a node at the cursor.

## Devices and channels

- **Tune channels, not the radio.** On **Auto**, a Device moves its window to cover the most wired channels while avoiding its DC spike (`5/5` green, `3/5` yellow, `0/5` red). See [Auto and manual](../operate/channels.md#auto-and-manual).
- **Sticky identity.** Unplugging keeps the node and its wires; replugging reconnects. Recordings, network exports, scans, hunts, and fed transmitters wait for the radio and count the gap as lost. **Stop** releases the hardware; **Forget radio** clears the node for another unit.
- **Live edits.** Changes apply immediately without saving. Empty ports show missing wires; red marks real faults only.
