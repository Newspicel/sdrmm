# Find out why nothing is heard

1. `overview`: problems first, then the state of the device and channel nodes.
2. State "No radio wired": connect iq. "Radio not connected": check `search` scope device. "Out of its radio's band": tune the radio, or set its tuning to auto.
3. `spectrum` on the channel node with `image`. No signal: antenna, gain or frequency. `tune` the gain up in steps; clipping in `inspect` means too much.
4. Signal there but no decode: wrong decoder, or off frequency. Compare the measured frequency and width with `describe` "decoder:...". ppm on the radio corrects a constant offset.
5. Decodes in `listen` but none in `query_log`: no wire from events to a decoder_log.
6. Silent audio: squelch on the channel, volumes on the speaker, a missing audio wire.
7. `read_api` /api/doctor checks the machine, /api/diagnostics has the log.
