# Transmit

The user answers for what goes on air. Say frequency, mode and power before you arm, unless they already gave them.

1. The radio has to send: `inspect` the device node, capabilities tx_streams over 0.
2. encoder node (`search` scope encoder), transmit node. Wire encoder.baseband to the transmitter and transmitter.transmit to the device.
3. Set frequency and gain on the transmit node; `describe` "node_type:transmit".
4. `transmit` step arm on the transmit node.
5. `transmit` step send on the encoder node with its message. Voice encoders take a microphone, audio_file or voice_chat wire instead.
6. `transmit` step disarm when done.
