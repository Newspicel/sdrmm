# DMR Transmit Implementation Plan

**Goal:** Send DMR voice, text and signalling from the app.

**Architecture:** `codec` gains speech encoders. `channels/src/dmr/air.rs` holds burst layout for
the synth and the encoder. `dmr/encoder/` holds the voice and data modulators over one keyer.

**Spec:** `docs/superpowers/specs/2026-12-29-dmr-transmit-design.md`

## Global Constraints

- No `//` comments, no `unwrap`/`expect` outside tests, 200 lines a function, 3000 a file.
- Every signal is checked through our own decoder.

## Review Focus

- Speech that stops mid-superframe: padded with silence, then a terminator.
- Speech that resumes while the last call closes: the call goes on, nothing is lost.
- No My ID, or a key of the wrong length: refused with the reason, nothing on the air.
- An alias or text with non-ASCII characters: arrives intact.
- A text longer than a packet: refused.

## Tasks

- [ ] **1. Speech encoders** (`codec/src/voice/encode.rs`): `HalfRateEncoder`, `FullRateEncoder`,
  `push`/`flush`. Test: a tone survives encode and decode at its level.
- [ ] **2. Air layer** (`dmr/air.rs`, `dmr/privacy.rs`): moved from the synth, plus idle burst,
  short LC, alias LC and `Encipher`. Existing DMR tests stay green.
- [ ] **3. Keyer** (`dmr/encoder/keyer.rs`): simplex, dual slot and repeater framing.
- [ ] **4. Voice encoder** (`dmr/encoder/voice.rs`): call state, settings, form. Tests for every mode
  and cipher.
- [ ] **5. Data encoder** (`dmr/encoder/data.rs`, `text.rs`): text, call alert, radio check; the decoder
  names the last two. The packet CRC is checked against a recorded radio.
- [ ] **6. Registry, docs, changeset, lint, tests.**
