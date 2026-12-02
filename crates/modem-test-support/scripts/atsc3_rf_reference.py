#!/usr/bin/env python3
"""ATSC 3.0 single-PLP reference signal from gr-atsc3 (Ron Economos), an independent
transmitter. Writes cf32, or with --ci16 a SigMF ci16 recording.

  python3 atsc3_rf_reference.py --ts in.ts --out out.cf32 --seconds 0.3 [options]
  python3 atsc3_rf_reference.py --ts in.ts --out out.cf32 --ci16 fixtures/atsc3/rf/name ...
  python3 atsc3_rf_reference.py --head in.ts out.ts 64
"""
import argparse
import hashlib
import json
import sys

def enum(name):
    import atsc3
    return getattr(atsc3, name)

def main():
    from gnuradio import gr, blocks, digital
    import atsc3
    p = argparse.ArgumentParser()
    p.add_argument("--ts", required=True)
    p.add_argument("--out", required=True)
    p.add_argument("--seconds", type=float, default=0.3)
    p.add_argument("--frame", default="NORMAL")
    p.add_argument("--rate", default="9_15")
    p.add_argument("--mod", default="256QAM")
    p.add_argument("--fec", default="BCH")
    p.add_argument("--fft", default="8K")
    p.add_argument("--gi", default="5_1024")
    p.add_argument("--pilot", default="SP3_4")
    p.add_argument("--boost", default="4")
    p.add_argument("--payload", type=int, default=72)
    p.add_argument("--preamble", type=int, default=2)
    p.add_argument("--fimode", default="PREAMBLE_ONLY")
    p.add_argument("--ti", default="OFF")
    p.add_argument("--tidepth", default="512")
    p.add_argument("--tiblocks", type=int, default=2)
    p.add_argument("--tifecblocks", type=int, default=14)
    p.add_argument("--l1b", default="1")
    p.add_argument("--l1d", default="1")
    p.add_argument("--cred", default="0")
    p.add_argument("--sbs", default="OFF")
    p.add_argument("--papr", default="OFF")
    p.add_argument("--interval", default="100")
    p.add_argument("--lls", default="OFF")
    p.add_argument("--ci16", default="")
    p.add_argument("--description", default="")
    a = p.parse_args()
    framesize = enum("FECFRAME_" + a.frame)
    rate = enum("C" + a.rate)
    fecmode = enum("PLP_FEC_" + {"BCH": "BCH", "CRC": "CRC32", "NONE": "NONE"}[a.fec])
    mod = enum("MOD_" + a.mod)
    fft = enum("FFTSIZE_" + a.fft)
    gi = enum("GI_" + a.gi)
    pilot = enum("PILOT_" + a.pilot)
    boost = enum("SPB_" + a.boost)
    sbs = enum("SBS_" + a.sbs)
    fimode = enum("FREQ_" + a.fimode)
    timode = enum("TI_MODE_" + a.ti)
    tidepth = enum("TI_DEPTH_" + a.tidepth)
    lls = enum("LLS_" + a.lls)
    cred = enum("CRED_" + a.cred)
    papr = enum("PAPR_" + a.papr)
    l1b = enum("L1_FEC_MODE_" + a.l1b)
    l1d = enum("L1_FEC_MODE_" + a.l1d)
    points = {"8K": 8192, "16K": 16384, "32K": 32768}[a.fft]
    guard = int(a.gi.split("_")[1])
    rate_hz = 384000 * 18
    tb = gr.top_block()
    src = blocks.file_source(1, a.ts, True)
    chain = [
        atsc3.alpbbheader_bb(framesize, rate, lls, enum("LLS_ONE_SERVICE")),
        atsc3.bbscrambler_bb(framesize, rate, fecmode),
        atsc3.bch_bb(framesize, rate, fecmode),
        atsc3.ldpc_bb(framesize, rate),
        atsc3.interleaver_bb(framesize, rate, mod),
        atsc3.modulator_bc(framesize, rate, mod),
        atsc3.framemapper_cc(framesize, rate, fecmode, mod, fft, a.payload, a.preamble, gi, pilot,
            boost, sbs, fimode, timode, tidepth, a.tiblocks, a.tifecblocks, a.tifecblocks, 0, lls,
            cred, enum("FLM_SYMBOL_ALIGNED"), 100, enum("TIF_NOT_INCLUDED"), enum("MISO_OFF"),
            papr, l1b, l1d),
        atsc3.freqinterleaver_cc(fft, a.payload, a.preamble, gi, pilot, sbs, fimode, cred, papr),
        atsc3.pilotgenerator_cc(fft, a.payload, a.preamble, gi, pilot, boost, sbs, cred,
            enum("MISO_OFF"), enum("MISO_TX_1_OF_2"), papr, enum("PILOTGENERATOR_TIME"), points, points),
        digital.ofdm_cyclic_prefixer(points, points + guard, 0, ""),
        atsc3.bootstrap_cc(fft, a.payload, a.preamble, gi, pilot, enum("MTTN_" + a.interval),
            enum("FLM_SYMBOL_ALIGNED"), 100, l1b, enum("BOOTSTRAP_MAJOR_VERSION_0"),
            enum("BOOTSTRAP_MINOR_VERSION_0"), enum("BOOTSTRAP_INTERPOLATION"),
            enum("SHOWLEVELS_OFF"), 3.3),
        blocks.head(gr.sizeof_gr_complex, int(a.seconds * rate_hz)),
    ]
    sink = blocks.file_sink(gr.sizeof_gr_complex, a.out)
    sink.set_unbuffered(False)
    tb.connect(src, *chain, sink)
    tb.run()
    if a.ci16:
        write_ci16(a.out, a.ci16, rate_hz, a.description)


def write_ci16(src, base, rate, description):
    import numpy as np
    x = np.fromfile(src, dtype=np.complex64)
    scale = 32767 / (6 * np.sqrt(np.mean(np.abs(x) ** 2)))
    y = np.empty(2 * len(x), dtype="<i2")
    y[0::2] = np.clip(np.round(x.real * scale), -32767, 32767)
    y[1::2] = np.clip(np.round(x.imag * scale), -32767, 32767)
    data = y.tobytes()
    open(base + ".sigmf-data", "wb").write(data)
    meta = {
        "global": {
            "core:datatype": "ci16_le",
            "core:sample_rate": rate,
            "core:version": "1.2.6",
            "core:description": description,
            "core:sha512": hashlib.sha512(data).hexdigest(),
        },
        "captures": [{"core:sample_start": 0}],
        "annotations": [{"core:sample_start": 0, "core:sample_count": len(x)}],
    }
    open(base + ".sigmf-meta", "w").write(json.dumps(meta, indent=2) + "\n")


def head(src, dst, count):
    data = open(src, "rb").read()
    packets = [data[i:i + 188] for i in range(0, len(data) - 187, 188)]
    kept = [p for p in packets if not (p[1] & 0x1F == 0x1F and p[2] == 0xFF)][:count]
    open(dst, "wb").write(b"".join(kept))

if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[1] == "--head":
        head(sys.argv[2], sys.argv[3], int(sys.argv[4]))
    else:
        main()
