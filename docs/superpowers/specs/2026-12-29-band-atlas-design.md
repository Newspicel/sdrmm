# Band atlas

Sweep a whole band, identify what is on it, remember it, and report what changes.

## Goal

Somewhere new, wire one radio and get a map of everything on the air: where, what, how often.
Leave it running and hear about new, gone and changed signals.

Not in scope: phones, geolocation of emitters, decoding more than the Spectrum monitor already does.

## Approaches

- **A, chosen:** Spectrum monitor sweeps, a new Atlas node remembers. One job per node, and the
  Atlas also works behind a monitor that stands still.
- **B:** everything inside Spectrum monitor. One node, but it would be a live decoder and a
  long-term memory at once.
- **C, ruled out:** a standalone node that sweeps and identifies. A second node doing the
  monitor's job and the Scanner's stepping.

## Patch

```patch
Device --iq--> Spectrum monitor --events--> Atlas --events--> Decoder log
```

## Spectrum monitor

- **Band** (`start_hz`, `stop_hz`) is what it covers. Wider than the Device window, it steps the
  Device across it, a window at a time. The Device must be on Auto and unlocked, as for the
  Scanner. Otherwise it covers the window it has.
- A window with a signal over the noise is held for **Dwell** (default 1 s) so the monitor
  identifies and decodes there. An empty window is left at once.
- **Firmware sweep** (default on): a radio that sweeps in firmware measures the whole band first,
  then the monitor steps only to the windows that showed a signal. Refused by the radio or the
  patch (recording, array, transmitter), it steps instead.
- After every retune the monitor drops the samples still in flight from the old tuning. Today it
  reads them at the new frequency.
- It reports its sweep on the face: round, where it is, how it sweeps.

## Wire contract

Two event kinds.

- **`sweep`**, from the Spectrum monitor: `BandSweep { round, start_hz, stop_hz, first_hz,
  step_hz, db, firmware }`. Peak power per bin for one stretch, at most 1,024 bins an event, on a
  bin grid fixed in absolute Hz. A firmware sweep and a stepped one send the same payload. A
  new `round` number says the last round is over. No `Log` capability, so it never fills a
  Decoder log.
- **`emitter`**, from the Atlas: `EmitterChange { change: new | gone | back | changed, emitter,
  detail }`. Has `Log`, so Decoder log, Event output and push take it.

## Atlas node

Tool. `events` in takes `transmission` and `sweep`. `events` out sends `emitter`.

- **Emitter:** frequency, bandwidth, modulation, protocol, level, first seen, last seen, rounds
  seen of rounds looked. A transmission joins the emitter whose band holds its centre, else
  starts one. Confirmed after two rounds, so a spike is not an emitter.
- **Panorama:** latest, max hold and occupancy per bin, from `sweep`.
- **Mode**
  - **Once:** takes one full round, then holds the picture.
  - **Learn:** every confirmed emitter becomes known, silently.
  - **Watch:** reports `new` once for a confirmed emitter that is not known, then knows it.
    Reports `gone` once when a known emitter is missed for more rounds in a row than its
    record makes likely (under 1 %, at least 3 rounds), and `back` when it returns. Reports
    `changed` when protocol, bandwidth (over 2x) or level (over 10 dB, three rounds running)
    differ from what is known, then knows the new value.
- **Actions:** Know, Forget (one emitter), Clear.
- **Saved:** emitters and the round count, per workspace and node, in the store. The panorama is
  rebuilt by the next round.
- **Limits:** 5,000 emitters. Reaching it shows on the face.
- **Face:** a zoomable map of the band. Band plan strip, panorama with max hold, occupancy,
  emitters marked by state (new, known, quiet, gone). Selecting one shows its record with Know
  and Forget. Mode, Clear and CSV export. Emitters and panorama come by REST when the status
  revision moves.

## Build order

1. Wire: payloads, kinds, monitor settings, Atlas node, status, actions. Codegen.
2. Engine: in-flight drop, sweep driver (stepped, firmware, standing), virtual radio tests.
3. Server: monitor status, Atlas hub, store, REST, tests.
4. Web: both faces, tests.
5. Docs, example patch, MCP guide, changeset, format, lint, check.

## Left to the builder

Bin step per band width, dwell bounds, thresholds for a signal over the noise, face layout.
