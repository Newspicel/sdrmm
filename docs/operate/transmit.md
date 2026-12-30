---
title: Transmit
description: Transmit voice, digital modes, waveforms, relays, satellite uplinks, transmit arrays, and MIMO links.
---

> [!CAUTION]
> Verify license, band plan, power, and antenna load before pressing **Arm**. Armed state is never saved across reloads.

```patch
[source] Microphone : Send mode
[encoder] NFM encoder : Audio FX + limiter
[output] Transmitter : Arm, level & timeout
[source] Device : Use = Send or Both

Microphone --audio--> NFM encoder
NFM encoder --baseband--> Transmitter
Transmitter --transmit--> Device
```

## Radios that send

Set Device **Use** to **Send** or **Both** (**Receive** never keys TX). TX gain lives on the Device; transmit frequency must fall inside the Device window. On **Auto** the Device moves to cover an armed Transmitter beside its channels; half-duplex radios send and receive in one window.

| Radio | Duplex | Notes |
|---|---|---|
| HackRF One | Half | RX pauses per burst; +14 dB Amp shared |
| ADALM-Pluto, AntSDR | Full | Per-lane TX attenuation |
| Aaronia SPECTRAN V6 | Half | RX pauses while sending |
| Signal Hound VSG60A / VSG200 | TX only | Output in dBm full scale |
| bladeRF, LimeSDR, USRP (Soapy) | Per board | Shared `TX` gain elements |
| Virtual Transceiver / Half-duplex | Full / half | Debug builds; other virtual radios receive it |

## Ways to feed a Transmitter

- **Message (e.g. APRS):** `Encoder baseband → Transmitter → Device transmit`. Set frequency (empty = Device centre), **Arm**, click **Send**.
- **Text (RTTY / PSK / CW):** type **Text** and click **Send**. CW supports `<AR>`, `<SK>`, `<BT>` and **Farnsworth** spacing. PSK sends BPSK or QPSK (USB sense). Frequency is carrier (CW, PSK) or mark/space centre (RTTY).
- **FT8 / FT4:** waits for the next matching UTC **Slot** and keys 0.5 s (FT8) or 0.3 s (FT4, with ramp) in. Set Transmitter to dial frequency and **Audio** to lowest tone. Long callsigns are hashed. Keep server clock on NTP. Wire the channel's `events` into the encoder and set **My call** and **My grid**: picking a decode fills in the reply and the opposite **Slot**. Nothing goes out until you press **Send**, and **Arm** drops what was sent before it. The encoder's `events` carry each contact once both reports and an RRR, RR73 or 73 have passed; give them a Decoder log of their own.
- **Voice (NFM / WFM / AM / SSB):** `Microphone audio → Encoder → Transmitter → Device`. **Send** mode: **Push to talk** (`Space`), **Voice activity**, or **Continuous**. **In** picks the microphone. Mic opens only while wired to an armed transmitter. WFM is mono. Voice encoders run [Audio FX](channels.md#audio-fx) plus a modulation limiter. Wire another channel's `audio` for a squelch-keyed relay, or see [Voice chat](voice-chat.md).
- **DMR voice:** as Voice, with **DMR** as the encoder. Set **My ID** first: nothing is sent without one.
  - **Mode:** **Simplex**, **Dual slot** (direct, two calls on one frequency) or **Repeater** (a continuous two-slot downlink, heard by radios on a repeater channel). It cannot talk through someone else's repeater.
  - **Privacy:** **Basic** (key 1 to 255, as in the radio) **Enhanced** (ARC4, DES, AES-128, AES-256 by key length) or **Other brand** (Anytone, Baofeng, Connect Systems, Hytera Basic, Kenwood, Retevis, TYT). Not allowed on amateur bands.
- **DMR data:** sends a text, call alert or radio check. Set **Format** to the text service the other radio uses: **Motorola**, **Hytera**, **DMR standard** or, for AnyTone radios set to DMR standard, **AnyTone**. **Privacy** encrypts texts, not alerts and checks.
- **Sound file:** `Audio file audio → Encoder → Transmitter → Device`. Arm, then press **Play**. Raise **Timeout** for files longer than 3 minutes.
- **Waveform:** single tone, two tones, linear sweep, or band noise with ramped edges. Use **Play**/**Stop**. To transmit an IQ file, wire a Recording Device to Transmitter.
- **ISM pulses (own devices, contained link):** OOK or 2-FSK. Replays logged ISM codes, custom pulse/gap lists (µs), or a de Bruijn sequence.
- **Channel / lane relay:** wire channel `baseband` or `Device iq` directly into Transmitter (use a frequency offset unless antennas are isolated).
- **Satellite uplink:** wire Satellite `control` → Transmitter `control` for Doppler-tracked passes ([Satellites](position-satellites.md#satellites)). Arming stays manual.

## Level, timeout, and width

- **Level:** stay several dB below full scale.
- **Timeout:** caps single burst length and disarms if exceeded.
- **Width:** 99% occupied bandwidth of the last burst; warns amber if wider than the channel. Rewiring disarms the Transmitter.
- **Mask:** headroom to the ITU-R SM.1541 emission mask in dBsd (advisory, not a compliance test). Warns amber with offset if exceeded.

| Encoder | Mask |
|---|---|
| NFM, APRS, DMR | SM.1541 land mobile 12.5 kHz, scaled to channel |
| AM, SSB | SM.1541 amateur (SSB centred on sideband) |
| Others | SM.1541 generic 40 log around occupied width |

## Transmit array

Spreads one Transmitter across multiple transmit lanes of a single radio to steer a beam.

```patch
[output] Transmitter
[tool] Direction finder
[tool] Transmit array : Geometry, azimuth, nulls
[source] Device : 2 transmit lanes

Transmitter --transmit--> Transmit array
Direction finder --bearing--> Transmit array
Transmit array --transmit--> Device
```

- **Antennas:** wire each `transmit` output in antenna order to a Device `transmit` lane on one radio (shared clock). **Geometry** matches [Array](arrays.md#geometry-and-pointing).
- **Aim:** set **Azimuth** from forward, or wire a Direction finder to `steer`.
- **Nulls:** up to 3 null azimuths (at most `antennas - 1`). Unsolvable nulls mute output.
- **Calibrate:** wire a receive lane hearing the array into `probe`, set **Probe** azimuth, arm, and click **Calibrate**. Each antenna sends a tone (~2 s for two antennas) to remove chain phase/gain offsets. Put the probe antenna well away from the array: one between the antennas calibrates for that spot, not the far field. The calibration stays across disarm and along a satellite pass, until the geometry changes or the frequency moves by more than 0.01 %. **Phase** and **Gain** trim manually.

### MIMO link

Sends two text-burst streams simultaneously over 2+ antennas at each end.

```patch
[tool] Encoder : MIMO link
[output] Transmitter
[tool] Transmit array
[source] Device : 2 transmit lanes

Encoder --baseband--> Transmitter
Transmitter --transmit--> Transmit array
Transmit array --transmit--> Device
```

- **Send:** stream 1 rides the beam; stream 2 is orthogonal. Two-stream mode requires a Transmit array with 2+ antennas.
- **Streams:** **Two** (150 kbit/s at QPSK) or **One, twice** (diversity over both antennas at half rate).
- **Points:** QPSK or 16-QAM. Up to 1,024 bytes per burst in 103 kHz.
- **Receive:** `Device lanes → Array → MIMO link` on 2–4 lanes of one radio. Reports **Rank**, **Cond** (condition number), and cross-path gains. Two streams require independent propagation paths (spaced or cross-polarized antennas with multipath).

| Radio | Transmit lanes |
|---|---|
| ADALM-Pluto (2r2t), AntSDR | 2 |
| bladeRF 2, USRP B210, LimeSDR (Soapy) | 2 |
| Virtual Transceiver | 2 |
