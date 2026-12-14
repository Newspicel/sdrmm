---
title: First receiver
description: Tune a local FM station with an RTL-SDR in four steps.
---

No hardware attached? Open **Library → Examples** and import **No radio** to use the built-in signal generator.

```patch
[source] Device : RTL-SDR 2.4 MS/s
[output] Scope : Band view
[channel] WFM : Broadcast FM
[output] Speaker : Live audio
[output] Readout : RDS text

Device --iq--> Scope
Device --iq--> WFM
WFM --audio--> Speaker
WFM --events--> Readout
```

1. **Select a radio.** Plug in an RTL-SDR, pick it on **Device**, and set **2.4 MS/s**. Missing? Click **Check hardware** or see [RTL-SDR](../radios/usb.md#rtl-sdr).
2. **Add WFM.** Click **+ Add → WFM**, wire `Device iq → WFM iq` and `WFM audio → Speaker audio`, and enter a local FM frequency. The Device retunes automatically.
3. **Play audio.** Press play on **Speaker** and raise Device gain without clipping. No sound? Move WFM squelch all the way left and click **Resume audio** if shown. See [Troubleshooting](../reference/troubleshooting.md#spectrum-works-but-audio-is-silent).
4. **Add RDS and Rack.** Wire `WFM events → Readout` for station name and radio text. Press `p` on any node to pin it to **Rack**, and `v` to switch views.

<figure>
  <img src="/docs/screens/rds-dark.png" alt="Broadcast FM receiver with RDS station name, radio text, and alternate frequencies" loading="lazy" />
</figure>
