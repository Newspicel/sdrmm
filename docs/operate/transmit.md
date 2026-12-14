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
