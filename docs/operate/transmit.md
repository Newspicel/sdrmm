---
title: Transmit
description: Arm safely, send APRS, FT8 or FT4, talk over NFM/AM/SSB with PTT, voice activity, or continuous, or relay baseband and lanes.
---

> [!CAUTION]
> Verify licence, band plan, power, and antenna load before pressing **Arm**. Armed state is never saved across reloads.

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

Set Device **Use** to **Send** or **Both** (**Receive** never keys TX). TX gain lives on the Device; transmit frequency must lie inside the Device's active window.

| Radio | Duplex | Notes |
|---|---|---|
| HackRF One | Half | RX pauses per burst; +14 dB Amp shared by RX/TX |
| ADALM-Pluto, AntSDR | Full | Per-lane TX attenuation |
| Aaronia SPECTRAN V6 | Half | RX pauses while sending |
| bladeRF, LimeSDR, USRP (Soapy) | Per board | Shared `TX` gain elements |
| Virtual Transceiver / Half-duplex | Full / half | Debug builds; other virtual radios hear it |

## Ways to feed a Transmitter

- **Message (e.g. APRS):** `Encoder baseband → Transmitter → Device transmit`. Set frequency (empty = Device centre), **Arm**, press **Send**.
- **Text (RTTY / PSK / CW):** as Message; type **Text**, press **Send**. CW keys prosigns written as `<AR>`, `<SK>`, `<BT>`; **Farnsworth** stretches the gaps to a slower overall speed. PSK sends BPSK or QPSK (**Modulation**), upper sideband sense. The frequency is the carrier (CW, PSK) or the centre between mark and space (RTTY).
- **FT8 / FT4:** a message waits for the next UTC period its **Slot** admits and starts 0.5 s (FT8) or 0.3 s (FT4, ramp first) in, as WSJT-X does. Set the Transmitter to the dial frequency; **Audio** is the lowest tone above it. Calls too long for the standard fields are hashed. Keep the server clock on NTP.
- **Voice (NFM / AM / SSB):** `Microphone audio → Encoder → Transmitter → Device`. Set **Send** to **Push to talk** (hold key or `Space`), **Voice activity**, or **Continuous**. The mic only opens while it reaches an armed transmitter. See [Voice chat](voice-chat.md) for Discord, TeamSpeak and Matrix. Wiring another channel's `audio` builds a squelch-keyed relay. Voice encoders include the [Audio FX](channels.md#audio-fx) chain plus a hard modulation limiter.
- **Waveform:** a tone, two tones, a linear sweep or band noise, ramped in and out. **Send** with **Play**; **Stop** ends a loop. To send an IQ recording, wire a Device playing it to the Transmitter.
- **ISM pulses (own devices, contained link):** OOK or 2-FSK. Replays a code as the ISM decoder logs it (coding, short/long µs, bits, hex), a pulse/gap list in µs, or a de Bruijn sequence holding every code of a length once.
- **Channel / lane relay:** wire channel `baseband` or `Device iq` directly into Transmitter (always set an offset frequency unless antennas are isolated).
- **Satellite uplink:** wire Satellite `control` → Transmitter `control`. During a pass it sends on the corrected uplink, then returns to its own frequency. Arming stays manual; an uplink outside the Device window mutes it with the reason. See [Satellites](position-satellites.md#satellites).

## Level, timeout, and width

- **Level:** keep several dB below full scale.
- **Timeout:** caps single burst duration, disarming if exceeded.
- **Width:** 99% occupied bandwidth of the last burst; warns amber if wider than the mode's channel (lower level/audio). Rewiring an armed Transmitter takes it off the air.
- **Mask:** headroom of the last burst to the mode's emission mask, in dB against its in-band peak (dBsd, ITU-R SM.1541). Amber, with the offset, once over. Advisory, not a compliance test.

| Encoder | Mask |
|---|---|
| NFM, APRS | SM.1541 land mobile 12.5 kHz mask, scaled to the channel |
| AM, SSB | SM.1541 amateur mask (SSB centred on its sideband) |
| Others | SM.1541 generic 40 log mask around the width |

## Transmit array

Spreads one Transmitter over the transmit lanes of one radio and steers the beam.

```patch
[output] Transmitter
[tool] Direction finder
[tool] Transmit array : Geometry, azimuth, nulls
[source] Device : 2 transmit lanes

Transmitter --transmit--> Transmit array
Direction finder --bearing--> Transmit array
Transmit array --transmit--> Device
```

- **Antennas:** one `transmit` output per antenna, in antenna order, each into its own Device `transmit` lane. All lanes sit on one radio, so they share a clock. **Geometry** works as on an [Array](arrays.md#geometry-and-pointing).
- **Aim:** **Azimuth** from forward. A direction finder wired into `steer` moves the beam to its bearing instead.
- **Nulls:** up to 3 azimuths to stay silent towards, at most one fewer than the antennas. A null the array cannot keep mutes it.
- **Calibrate:** wire a receive lane that hears the array into `probe`, set **Probe** to where it stands, arm, press **Calibrate**. Each antenna sends a tone in turn, about 2 s for two antennas, and the measured chain differences leave the drive. A retune drops the measurement. **Phase** and **Gain** trim by hand.

### MIMO link

Two streams at once over two antennas at each end, as text bursts.

```patch
[tool] Encoder : MIMO link
[output] Transmitter
[tool] Transmit array
[source] Device : 2 transmit lanes

Encoder --baseband--> Transmitter
Transmitter --transmit--> Transmit array
Transmit array --transmit--> Device
```

- **Send:** stream 1 rides the beam, stream 2 lies across it. A two-stream encoder needs a Transmit array of two antennas or more.
- **Streams:** **Two** sends two streams, 150 kbit/s at QPSK. **One, twice** sends one stream over both antennas at half the rate and survives a path fading out.
- **Points:** QPSK or 16-QAM. A burst carries up to 1024 bytes in 103 kHz.
- **Receive:** `Device lanes → Array → MIMO link` on 2 to 4 lanes of one radio. Each burst is an event. **Rank** is the streams the channel carries, **Cond** the strong path over the weak one, and `1 to 2` the gain from stream 1 to lane 2.
- Two streams need two paths that differ: antennas apart or crossed, and reflections. Two antennas on one cable carry one.

| Radio | Transmit lanes |
|---|---|
| ADALM-Pluto (2r2t), AntSDR | 2 |
| bladeRF 2, USRP B210, LimeSDR (Soapy) | 2 |
| Virtual Transceiver | 2 |
