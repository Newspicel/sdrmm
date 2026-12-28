# Follow a trunked radio system

1. `find_signals` over the band. A control channel is always on; DMR and P25 are 12.5 kHz wide, TETRA 25 kHz.
2. Add a trunk node, wired from the radio's iq. `describe` "node_type:trunk" shows its settings: decoder, protocol, control_hz, talkgroups.
3. The radio has to see the control and voice channels at once: raise its sample rate if they are far apart.
4. Wire events into a decoder_log and audio into a speaker or audio_recorder. An event_filter between them keeps only calls.
5. `inspect` the trunk node after some seconds. No site: wrong frequency or protocol.
6. `query_log` with kinds ["call"]. A call's audio: `read_api` /api/calls/{id}/audio with the id from the detailed event.
