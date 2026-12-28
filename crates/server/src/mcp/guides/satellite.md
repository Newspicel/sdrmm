# Receive a satellite

1. `search` scope satellite with its name. `read_api` /api/satellites/{catalog}/transmitters lists its downlinks.
2. Add a gps node with the station position, a satellite node with its tle and downlink_hz, and a channel with the decoder.
3. Wire gps.position to the satellite, satellite.control to the channel, the radio's iq to the channel.
4. The channel follows Doppler during the pass.
5. Also from satellite.control: rotator to point, device or recorder to run only during a pass.
6. `inspect` shows problems. `search` scope example has a ready satellite pass.
