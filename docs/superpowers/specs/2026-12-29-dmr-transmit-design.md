# DMR transmit

**Why:** talk to real DMR radios from the app, not only hear them. TETRA follows as its own project.

## Goals

- **DMR** encoder: takes an audio wire, sends AMBE+2 voice.
  - Mode: Simplex, Dual slot direct (TS1/TS2), Repeater (continuous two-slot downlink: CACH,
    short LC activity, idle fill on the other slot).
  - Color code, slot, call (Group / Private / All), To, My ID, talker alias.
  - Encryption: Basic Privacy (16-bit key), ARC4 40, AES-128, AES-256, with late entry.
- **DMR data** encoder: takes messages. Text (Motorola or DMR standard), call alert, radio check.
- Software AMBE+2 half rate and IMBE full rate encoding in `codec`, ready for P25 and NXDN.
- Nothing goes out without a My ID, or with a key that does not fit.

## Non-goals

- Working through someone else's repeater: its uplink needs slot timing taken from its downlink.
- Encrypted text, radio disable, remote monitor, chip encoding.

## Approaches

1. **Encoder modules on a shared air layer (picked).** Burst layout moves out of the test synth so
   both use one copy. The encoder streams.
2. Wrap the test synth: renders whole calls, so no live voice.
3. A repeater node: would be a second thing that sends DMR. A DMR channel's audio wired into the
   encoder already relays.

The AMBE+2 encoder ships; the project owner decided so for the EU.
