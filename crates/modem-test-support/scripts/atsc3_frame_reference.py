"""ATSC 3.0 bootstrap, pilot and frequency interleaver vectors from gr-atsc3.

Usage: python3 atsc3_frame_reference.py fixtures/atsc3/frame  (gr-atsc3 importable as `atsc3`)
"""

import json
import struct
import sys
from pathlib import Path

import numpy as np
from gnuradio import blocks, gr

import atsc3

FFT_POINTS = {"8K": 8192, "16K": 16384, "32K": 32768}
DATA_MARK = -7.0

FRAMES = {
    "8k_sp6_2": dict(fft="8K", gi="GI_5_1024", sp="SP6_2", boost=4, sbs=True, cred=0, tr=False, pre=2, pay=6),
    "16k_sp6_4_tr": dict(fft="16K", gi="GI_7_2048", sp="SP6_4", boost=2, sbs=False, cred=3, tr=True, pre=2, pay=6),
    "32k_sp8_2_tr": dict(fft="32K", gi="GI_9_3072", sp="SP8_2", boost=1, sbs=True, cred=1, tr=True, pre=1, pay=5),
    "8k_sp32_4_tr": dict(fft="8K", gi="GI_1_192", sp="SP32_4", boost=3, sbs=True, cred=1, tr=True, pre=2, pay=7),
}

BOOTSTRAPS = {
    "bootstrap_minor0_6m144": dict(fft="8K", gi="GI_5_1024", sp="SP6_2", mttn="MTTN_100", l1b=1, minor=0, interp=False),
    "bootstrap_minor3_6m144": dict(fft="32K", gi="GI_12_4864", sp="SP6_2", mttn="MTTN_2900", l1b=5, minor=3, interp=False),
    "bootstrap_minor0_6m912": dict(fft="8K", gi="GI_5_1024", sp="SP6_2", mttn="MTTN_100", l1b=1, minor=0, interp=True),
}


def run(source, block, count):
    tb = gr.top_block()
    sink = blocks.vector_sink_c()
    tb.connect(blocks.vector_source_c(source.tolist(), False), block, blocks.head(gr.sizeof_gr_complex, count), sink)
    tb.run()
    return np.array(sink.data(), dtype=np.complex64)


def common(c):
    return (
        getattr(atsc3, "FFTSIZE_" + c["fft"]),
        getattr(atsc3, c["gi"]),
        getattr(atsc3, "PILOT_" + c["sp"]),
        atsc3.SBS_ON if c["sbs"] else atsc3.SBS_OFF,
        getattr(atsc3, "CRED_%d" % c["cred"]),
        atsc3.PAPR_TR if c["tr"] else atsc3.PAPR_OFF,
    )


def symbol_carriers(c):
    first = {"8K": 6529, "16K": 13057, "32K": 26113}[c["fft"]]
    rest = {"8K": 6913 - 96 * c["cred"], "16K": 13825 - 192 * c["cred"], "32K": 27649 - 384 * c["cred"]}[c["fft"]]
    return [first] + [rest] * (c["pre"] + c["pay"] - 1)


def pilots(c):
    fft, gi, sp, sbs, cred, papr = common(c)
    carriers = symbol_carriers(c)
    ramp = (np.arange(sum(carriers), dtype=np.float64) + 1).astype(np.float32) + 1j * np.float32(DATA_MARK)
    block = atsc3.pilotgenerator_cc(
        fft, c["pay"], c["pre"], gi, sp, getattr(atsc3, "SPB_%d" % c["boost"]), sbs, cred,
        atsc3.MISO_OFF, atsc3.MISO_TX_1_OF_2, papr, atsc3.PILOTGENERATOR_FREQ, FFT_POINTS[c["fft"]], 1,
    )
    return run(ramp.astype(np.complex64), block, sum(carriers)), carriers


def encode_pilots(frame, carriers):
    out = bytearray()
    counts = []
    cell = 0
    pos = 0
    for n in carriers:
        symbol = frame[pos : pos + n]
        pos += n
        data = symbol.imag == DATA_MARK
        cells = symbol.real[data]
        assert np.array_equal(cells, np.arange(cell + 1, cell + 1 + len(cells), dtype=np.float32))
        cell += len(cells)
        counts.append(len(cells))
        others = np.flatnonzero(~data)
        assert np.all(symbol.imag[others] == 0)
        out += struct.pack("<II", n, len(others))
        for k in others:
            out += struct.pack("<Hf", int(k), float(symbol.real[k]))
    return bytes(out), counts


def fnv1a64(values):
    h = 0xCBF29CE484222325
    for byte in values.astype("<u4").tobytes():
        h = ((h ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def interleave(c, counts):
    fft, gi, sp, sbs, cred, papr = common(c)
    total = sum(counts)
    block = atsc3.freqinterleaver_cc(fft, c["pay"], c["pre"], gi, sp, sbs, atsc3.FREQ_ALL_SYMBOLS, cred, papr)
    out = run(np.arange(total, dtype=np.float32).astype(np.complex64), block, total).real.astype(np.int64)
    lines = []
    pos = 0
    for l, n in enumerate(counts):
        perm = out[pos : pos + n] - pos
        pos += n
        assert sorted(perm.tolist()) == list(range(n))
        lines.append("%d %d %016x %s" % (l, n, fnv1a64(perm), " ".join(str(v) for v in perm[:8])))
    return "\n".join(lines) + "\n"


def bootstrap(c):
    frame_syms = 8
    g = int(c["gi"].split("_")[2])
    frame = frame_syms * (FFT_POINTS[c["fft"]] + g)
    block = atsc3.bootstrap_cc(
        getattr(atsc3, "FFTSIZE_" + c["fft"]), frame_syms - 2, 2, getattr(atsc3, c["gi"]), getattr(atsc3, "PILOT_" + c["sp"]),
        getattr(atsc3, c["mttn"]), atsc3.FLM_SYMBOL_ALIGNED, 100, getattr(atsc3, "L1_FEC_MODE_%d" % c["l1b"]),
        atsc3.BOOTSTRAP_MAJOR_VERSION_0, getattr(atsc3, "BOOTSTRAP_MINOR_VERSION_%d" % c["minor"]),
        atsc3.BOOTSTRAP_INTERPOLATION if c["interp"] else atsc3.BOOTSTRAP_VALIDATION, atsc3.SHOWLEVELS_OFF, 2.0,
    )
    samples = 4 * 3072 * 9 // 8 if c["interp"] else 4 * 3072
    return run(np.zeros(frame, dtype=np.complex64), block, samples)


def main(target):
    target = Path(target)
    target.mkdir(parents=True, exist_ok=True)
    for name, c in FRAMES.items():
        frame, carriers = pilots(c)
        data, counts = encode_pilots(frame, carriers)
        (target / ("pilots_%s.bin" % name)).write_bytes(data)
        (target / ("interleave_%s.txt" % name)).write_text(interleave(c, counts))
        print(name, json.dumps(counts))
    for name, c in BOOTSTRAPS.items():
        bootstrap(c).astype("<c8").tofile(target / (name + ".cf32"))
        print(name)


if __name__ == "__main__":
    main(sys.argv[1])
