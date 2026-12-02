# ATSC 3.0 RF references

Whole transmissions from [gr-atsc3](https://github.com/drmpeg/gr-atsc3) by Ron Economos, run as
a black box. ci16 SigMF pairs at 6.912 MS/s, 6 MHz, centred at 0 Hz.

| Stem | FFT | GI | Pilots | FEC frame | PLP | TI |
| --- | --- | --- | --- | --- | --- | --- |
| `frame_8k_256qam_6m912` | 8K | 1024 | SP3_4 | 64K | 256QAM 9/15, BCH | off |
| `cti_16k_qpsk_6m912` | 16K | 768 | SP8_2 | 64K | QPSK 7/15, BCH | CTI, 512 rows |
| `hti_32k_1024qam_6m912` | 32K | 768 | SP32_2 | 64K | 1024QAM 11/15, BCH | HTI, 2 FEC blocks |
| `short_16k_16qam_6m912` | 16K | 1536 | SP6_2 | 16K | 16QAM 6/15, BCH | off |

Every PLP carries `media.ts`, a 2.5 Mbit/s mux of `fixtures/broadcast_audio/pattern.hevc` and
`tone.ac3`. `media_head.ts` holds its first 64 packets, which each decode must match bit for
bit.

```sh
ffmpeg -stream_loop 2 -r 25 -i fixtures/broadcast_audio/pattern.hevc \
  -stream_loop 2 -i fixtures/broadcast_audio/tone.ac3 -c copy -f mpegts \
  -mpegts_service_id 3 -metadata service_name="SDRmm 3.0" -metadata service_provider="SDRmm" \
  -muxrate 2500000 media.ts
S="python3 crates/modem-test-support/scripts/atsc3_rf_reference.py --ts media.ts --out x.cf32"
R=fixtures/atsc3/rf
$S --ci16 $R/frame_8k_256qam_6m912 --seconds 0.12
$S --ci16 $R/cti_16k_qpsk_6m912 --seconds 0.1 --fft 16K \
  --gi 4_768 --pilot SP8_2 --boost 0 --rate 7_15 --mod QPSK --payload 24 --preamble 1 \
  --fimode ALL_SYMBOLS --ti CONVOLUTIONAL --tidepth 512 --l1b 3 --l1d 3 --interval 250
$S --ci16 $R/hti_32k_1024qam_6m912 --seconds 0.08 --fft 32K \
  --gi 4_768 --pilot SP32_2 --boost 0 --rate 11_15 --mod 1024QAM --payload 6 --preamble 1 \
  --fimode ALL_SYMBOLS --ti HYBRID --tiblocks 1 --tifecblocks 2 --l1b 2 --l1d 4 --interval 100
$S --ci16 $R/short_16k_16qam_6m912 --seconds 0.1 --fft 16K \
  --gi 6_1536 --pilot SP6_2 --boost 2 --frame SHORT --rate 6_15 --mod 16QAM --fec BCH \
  --payload 12 --preamble 2 --cred 2 --sbs ON --l1b 5 --l1d 6 --interval 150
python3 crates/modem-test-support/scripts/atsc3_rf_reference.py --head media.ts $R/media_head.ts 64
```

gr-atsc3's ALP header block sizes packets for BCH whatever the outer code, so CRC and no outer
code PLPs come out mis-framed; every vector uses BCH.
