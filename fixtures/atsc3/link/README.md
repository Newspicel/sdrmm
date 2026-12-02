# ATSC 3.0 link layer references

Outputs of [gr-atsc3](https://github.com/drmpeg/gr-atsc3), run as a black box. No gr-atsc3
code or tables are copied.

| File | Content |
| --- | --- |
| `long_13_15.bb` | Scrambled baseband packets, 64K, 13/15, BCH: 5 of 6996 bytes |
| `short_9_15_lls.bb` | Scrambled baseband packets, 16K, 9/15, BCH, LLS on: 36 of 1194 bytes |
| `hti_l1.bin` | L1-Basic and L1-Detail, 25 bytes each, HTI PLP |
| `hti_cells.u32` | Marker ids of one HTI subframe: 2 TI blocks, 3 FEC blocks of 2025 cells |
| `cti_l1.bin` | L1-Basic and L1-Detail of frame 10, CTI PLP of 40500 cells, 512 rows |
| `cti_cells.u32` | Marker ids of the first 4096 PLP cells of frames 0 and 10 |

The transport stream fed to the baseband blocks is two PIDs with null packets, rebuilt by the
tests. Marker ids are little-endian `u32`: the input cell index, `0xFFFFFFFF` for initial
interleaver cells. L1 bytes were found by a CRC-32 search over the preamble cells.

Regenerate with GNU Radio and gr-atsc3:

```sh
python3 crates/modem-test-support/scripts/atsc3_link_reference.py fixtures/atsc3/link
lldb --batch -o run -- python3 crates/modem-test-support/scripts/atsc3_link_interleaver.py fixtures/atsc3/link
```

The frame mapper crashed on macOS unless started under a debugger.
