# Feature roadmap

Remove an item once it ships.

## 1. Transmit

Already there: a Transmitter node armed by hand, fed by an encoder (NFM, WFM, AM, SSB voice from a
Microphone, an audio file or a channel's audio, APRS, RTTY, PSK and CW text, FT8 and FT4 messages, waveforms,
ISM pulse trains, plugin encoders), by a channel's baseband or by a lane, on HackRF, AD936x/Pluto,
Soapy and the virtual radios. Level, timeout, on-air state, occupied width, an emission mask
readout, a PTT key and VOX included. A Transmit array steers one transmitter across a
radio's transmit lanes, with nulls and a probe calibration, and carries the two streams of a
MIMO link, which an array processor takes apart again.

### Sources
- Encoders for the remaining modes, over the frame/bit codec each protocol already owns

### Security research (own DUT, contained link)
- Rolling-code capture and implementation analysis
- Interference and jam-susceptibility testing
- Flood, spam and malformed-broadcast testing
- Targeted protocol fuzzing

## 2. Codeplugs
- AnyTone D890UV: the general-settings block, GPS, both APRS flavours, roaming, encryption keys,
  DTMF/2-tone/5-tone, satellite and boot settings, and the per-channel long tail (custom CTCSS,
  talkaround, call confirm, ranging, scrambler, TX colour code) are not read
- AnyTone: transmit shift direction bits are inferred, not measured. Needs a radio read with a
  shifted channel
- Radtel RT-4D: settings blocks, keys and message templates are read but not modelled
