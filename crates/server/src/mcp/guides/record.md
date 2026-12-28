# Record and play back

- IQ: recorder node, radio iq or channel baseband in. Audio: audio_recorder node, audio in.
- Start and stop with `edit_canvas` set, data {"recording": true} or false.
- pre_roll_s on a recorder keeps the seconds before the start.
- skip_silence on an audio_recorder cuts the gaps.
- A schedule node wired to control starts it by the clock, a satellite node by the pass.
- `search` scope recording or audio_recording finds files. `read_api` /api/audiorecordings/{file} returns a short one as audio.
- To play IQ back, use the recording as the device of a device node (`search` scope device), then `control` playback.
