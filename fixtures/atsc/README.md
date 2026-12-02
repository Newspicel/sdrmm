# ATSC fixtures

WCVB-TV Boston, 8-VSB off air, from the MathWorks ATSC data set
(`WCVB_Captured_IQ_int8.dat`, `wcvb_1.ts`). License of the data set unknown.

| File | What |
| --- | --- |
| `wcvb_offair_10m76.sigmf-data/-meta` | 0.3 s from 4.0 s of the raw capture, ci16 at the symbol rate 10.762 MS/s |
| `wcvb_offair_10m76.ts` | the broadcast packets that span, from `wcvb_1.ts` |
| `wcvb_psip.ts` | PAT, PMT and TVCT packets of `wcvb_1.ts` |

Made with `crates/modem-test-support/scripts/atsc_fixture.py`:

```sh
python3 -I atsc_fixture.py iq WCVB_Captured_IQ_int8.dat 12500000 4.0 0.3 wcvb_offair_10m76
ATSC_DUMP=decoded.ts cargo test -p sdrmm-channels the_off_air_excerpt
python3 -I atsc_fixture.py ts decoded.ts wcvb_1.ts wcvb_offair_10m76.ts
```

The receiver repairs 3634 of 3769 packets of the excerpt, all in the broadcast; the first
field goes to settling. On the whole capture (`the_whole_capture_decodes`, ignored) it repairs
257681 packets with no failure.
