# ATSC 3.0 bootstrap and framing references

Made by gr-atsc3, used only as a black box. Signals are little-endian complex float32.

| File | Content |
| --- | --- |
| `bootstrap_minor0_6m144.cf32` | Bootstrap 0.0 at 6.144 MS/s: 6 MHz, `min_time_to_next` 1, `bsr_coefficient` 2, `preamble_structure` 20 |
| `bootstrap_minor3_6m144.cf32` | Bootstrap 0.3 at 6.144 MS/s: `min_time_to_next` 24, `preamble_structure` 159 |
| `bootstrap_minor0_6m912.cf32` | The first, resampled by gr-atsc3 to 6.912 MS/s |
| `pilots_<frame>.bin` | Per symbol `<II` carriers and non-data count, then `<Hf` relative carrier and real value; reserved tones are 0 |
| `interleave_<frame>.txt` | Per symbol: index, cells, FNV-1a 64 of the u32 LE interleaved ramp, first 8 outputs |

| Frame | FFT | GI | Pattern | Boost | `C_red_coeff` | TR | Preamble | Payload |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `8k_sp6_2` | 8K | 1024 | SP6_2 | 4 | 0 | No | 2 | 6, SBS first |
| `16k_sp6_4_tr` | 16K | 2048 | SP6_4 | 2 | 3 | Yes | 2 | 6 |
| `32k_sp8_2_tr` | 32K | 3072 | SP8_2 | 1 | 1 | Yes | 1 | 5, SBS first |
| `8k_sp32_4_tr` | 8K | 192 | SP32_4 | 3 | 1 | Yes | 2 | 7, SBS first |

The last payload symbol is always an SBS.

Regenerate with gr-atsc3 importable as `atsc3`:

```sh
python3 crates/modem-test-support/scripts/atsc3_frame_reference.py fixtures/atsc3/frame
```
