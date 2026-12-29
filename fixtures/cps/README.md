# Codeplug images

Radio memory images for the CPS tests, in the form `Image::to_bytes` writes: for each segment a
4-byte little-endian address, a 4-byte little-endian length, then that many bytes.

| File | Source |
|---|---|
| `anytone-d890uv-v100.img` | Read from a real D890UV |
| `radtel-rt4d-handbuilt.img` | Not a device dump. The RT-4D regions written by hand from the addresses, strides and field offsets in `crates/cps/src/radtel/`, holding four channels, three contacts, one group list, two zones, and the first unused list and zone under their factory names. Offsets and defaults match a read of a real RT-4D. |

`crates/cps/tests/` reads both with `include_bytes!`, so Git tracks them.
