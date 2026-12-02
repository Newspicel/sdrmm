# ATSC 3.0 BICM references

Black-box output of [gr-atsc3](https://github.com/drmpeg/gr-atsc3) (`interleaver_bb`,
`modulator_bc`, `ldmcombiner_cc`), compared against the A/322 implementation in
`crates/modem/src/atsc3`.

| File | Contents |
| --- | --- |
| `interleave.u64` | FNV-1a digest of the cell words for 16 code words whose bit `i` is bit `b` of `i`, every long and short mode |
| `points.f32` | Per code rate: QPSK to 256QAM by label, then the 1024 and 4096QAM levels of each axis |
| `nuc1d.u64` | FNV-1a digest of every 1024 and 4096QAM point in units of 1e-4 |
| `ldm.f32` | Combiner output at every injection level for 16 fixed core and enhanced cells |

Floats are little-endian. The 16 index planes pin the whole bit permutation.

Regenerate with a Python that imports GNU Radio 3.10 and gr-atsc3:

```sh
python3 crates/modem-test-support/scripts/atsc3_bicm_oracle.py fixtures/atsc3/bicm
```

The interleaving orders and constellation tables come from the A/322 text:

```sh
python3 crates/modem-test-support/scripts/atsc3_bicm_tables.py a322.txt crates/modem/src/atsc3
cargo fmt --all
```
