"""ATSC 3.0 BICM reference vectors from gr-atsc3, used only as a black-box transmitter.

Usage: crates/modem-test-support/scripts/atsc3_bicm_oracle.py fixtures/atsc3/bicm
(run with a Python that imports GNU Radio 3.10 and gr-atsc3's `atsc3` module).
"""

import struct
import sys
from pathlib import Path

import numpy as np
from gnuradio import blocks, gr
import atsc3

RATES = [atsc3.C2_15, atsc3.C3_15, atsc3.C4_15, atsc3.C5_15, atsc3.C6_15, atsc3.C7_15,
         atsc3.C8_15, atsc3.C9_15, atsc3.C10_15, atsc3.C11_15, atsc3.C12_15, atsc3.C13_15]
MODS = [(atsc3.MOD_QPSK, 2), (atsc3.MOD_16QAM, 4), (atsc3.MOD_64QAM, 6),
        (atsc3.MOD_256QAM, 8), (atsc3.MOD_1024QAM, 10), (atsc3.MOD_4096QAM, 12)]
FRAMES = [(atsc3.FECFRAME_NORMAL, 64800, MODS), (atsc3.FECFRAME_SHORT, 16200, MODS[:4])]
LDM_LEVELS = [getattr(atsc3, n) for n in sorted(
    (n for n in dir(atsc3) if n.startswith("LDM_LEVEL_")), key=lambda n: int(n[10:-2]))]
LDM_SAMPLES = 16
LDM_BLOCK = 5400
PLANES = 16
FNV_OFFSET = 0xcbf29ce484222325
FNV_PRIME = 0x100000001b3


def fnv1a(data):
    h = FNV_OFFSET
    for byte in data:
        h = ((h ^ byte) * FNV_PRIME) & 0xffffffffffffffff
    return h


def run(source, block, sink):
    tb = gr.top_block()
    tb.connect(source, block, sink)
    tb.run()
    return np.array(sink.data())


def interleave_digest(frame, length, rate, mod):
    """Frame b carries bit b of each code word index, so the cells name every bit's source."""
    index = np.arange(length)
    bits = np.concatenate([(index >> b) & 1 for b in range(PLANES)]).astype(np.uint8)
    words = run(blocks.vector_source_b(bits.tolist()), atsc3.interleaver_bb(frame, rate, mod),
                blocks.vector_sink_s())
    return fnv1a(words.astype("<u2").tobytes()), words


def points(rate, mod, bits):
    cells = 64800 // bits
    words = [i % (1 << bits) for i in range(cells)]
    out = run(blocks.vector_source_s(words), atsc3.modulator_bc(atsc3.FECFRAME_NORMAL, rate, mod),
              blocks.vector_sink_c())
    return out[:1 << bits]


def axis_words(bits, odd):
    """Words sweeping the five or six bits of one axis, the other axis held at zero."""
    half = bits // 2
    out = []
    for value in range(1 << half):
        word = 0
        for n in range(half):
            if value >> (half - 1 - n) & 1:
                word |= 1 << (bits - 1 - (2 * n + odd))
        out.append(word)
    return out


def quantized_digest(cells):
    pairs = np.stack([np.round(cells.real * 1e4), np.round(cells.imag * 1e4)], axis=1)
    return fnv1a(pairs.astype("<i4").tobytes())


def ldm_inputs():
    i = np.arange(LDM_SAMPLES, dtype=np.float64)
    core = np.cos(0.7 * i) + 1j * np.sin(1.3 * i)
    enhanced = np.cos(0.3 * i + 1.0) + 1j * np.sin(0.9 * i)
    return core.astype(np.complex64), enhanced.astype(np.complex64)


def ldm(level):
    """The combiner works in blocks of 5400 cells, so the inputs repeat to fill one."""
    core, enhanced = (np.resize(x, LDM_BLOCK) for x in ldm_inputs())
    tb = gr.top_block()
    sink = blocks.vector_sink_c()
    combiner = atsc3.ldmcombiner_cc(level)
    tb.connect(blocks.vector_source_c(core.tolist()), (combiner, 0))
    tb.connect(blocks.vector_source_c(enhanced.tolist()), (combiner, 1))
    tb.connect(combiner, sink)
    tb.run()
    return np.array(sink.data(), dtype=np.complex64)[:LDM_SAMPLES]


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    dump = Path(sys.argv[2]) if len(sys.argv) > 2 else None
    digests = []
    for frame, length, mods in FRAMES:
        for mod, bits in mods:
            for r, rate in enumerate(RATES):
                digest, words = interleave_digest(frame, length, rate, mod)
                if len(words) != PLANES * length // bits:
                    raise SystemExit(f"{length} {bits} {r}: {len(words)} cells")
                digests.append(digest)
                if dump:
                    words.astype("<u2").tofile(dump / f"il_{length}_{bits}_{r}.u2")
    (out / "interleave.u64").write_bytes(struct.pack(f"<{len(digests)}Q", *digests))
    cells, nuc = [], []
    for r, rate in enumerate(RATES):
        for mod, bits in MODS[:4]:
            cells.append(points(rate, mod, bits))
        for mod, bits in MODS[4:]:
            full = points(rate, mod, bits)
            if dump:
                full.astype(np.complex64).tofile(dump / f"pt_{bits}_{r}.c8")
            nuc.append(quantized_digest(full))
            cells.append(full[axis_words(bits, 1)].real.astype(np.float32).view(np.complex64))
            cells.append(full[axis_words(bits, 0)].imag.astype(np.float32).view(np.complex64))
    np.concatenate(cells).astype(np.complex64).tofile(out / "points.f32")
    (out / "nuc1d.u64").write_bytes(struct.pack(f"<{len(nuc)}Q", *nuc))
    np.concatenate([ldm(level) for level in LDM_LEVELS]).tofile(out / "ldm.f32")


if __name__ == "__main__":
    main()
