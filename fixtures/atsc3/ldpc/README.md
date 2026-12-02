# ATSC 3.0 FEC references

Outputs of [gr-atsc3](https://github.com/drmpeg/gr-atsc3), used as a black box. No code or
tables of it are in this repository.

| File | Content |
| --- | --- |
| `parity_long.bin`, `parity_short.bin` | LDPC parity of all 12 rates, 2/15 first, MSB first |
| `outer_long.bin`, `outer_short.bin` | Per rate: BCH parity (24 or 21 bytes), then CRC-32 (4 bytes) |
| `l1_basic_N.u8` | L1-Basic cells of mode N, L1-Detail in mode 3 |
| `l1_detail_N.u8` | L1-Detail cells of mode N, L1-Basic in mode 1 |

Messages are xorshift32 bits from seed `N_inner + rate numerator`. LDPC words carry the
BCH parity after the message. A QPSK cell byte is `(imag < 0) * 2 + (real < 0)`; other
cells hold the index of their constellation point in order of first appearance.

gr-atsc3 punctures L1-Basic mode 7 with `B = 12766`, A/322 Table 6.24 has 12776, so
`l1_basic_7.u8` has 71 cells, not 69. It also leaves 16 reserved L1-Basic bits undefined.
The tests account for both.

Regenerate with gr-atsc3 importable:

```sh
python3 crates/modem-test-support/scripts/atsc3_ldpc_reference.py fixtures/atsc3/ldpc
```

Tables come from the standard's `pdftotext -layout` output:

```sh
python3 crates/modem-test-support/scripts/atsc3_ldpc_tables.py a322.txt crates/modem/src/atsc3
```
