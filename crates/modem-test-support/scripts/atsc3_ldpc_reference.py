"""Writes ATSC 3.0 FEC reference vectors with gr-atsc3 as an independent encoder.

Usage: python3 atsc3_ldpc_reference.py fixtures/atsc3/ldpc
with gr-atsc3 (GNU Radio 3.10) importable as `atsc3`.
"""

import ctypes
import os
import sys
import tempfile
from pathlib import Path

import atsc3
from gnuradio import blocks, gr

FRAMES = {"long": (atsc3.FECFRAME_NORMAL, 64800, 192), "short": (atsc3.FECFRAME_SHORT, 16200, 168)}
RATES = [getattr(atsc3, f"C{rate}_15") for rate in range(2, 14)]
MODES = [getattr(atsc3, f"L1_FEC_MODE_{mode}") for mode in range(1, 8)]
BASIC_CELLS = [3820, 934, 484, 259, 163, 112, 71]
PLP_CELLS = 2000


def message(length, seed):
    """xorshift32 from seed | 1, one bit a step: the same as the Rust tests."""
    state = (seed | 1) & 0xFFFFFFFF
    bits = []
    for _ in range(length):
        state ^= (state << 13) & 0xFFFFFFFF
        state ^= state >> 17
        state ^= (state << 5) & 0xFFFFFFFF
        bits.append(state & 1)
    return bits


def pack(bits):
    out = bytearray((len(bits) + 7) // 8)
    for index, bit in enumerate(bits):
        out[index // 8] |= bit << (7 - index % 8)
    return bytes(out)


def run(chain, data):
    top = gr.top_block()
    source = blocks.vector_source_b(data)
    sink = blocks.vector_sink_b()
    top.connect(source, *chain, sink)
    top.run()
    return list(sink.data())


def codewords(out):
    """Per code: BCH parity, the CRC and the LDPC parity of the BCH code word."""
    for name, (frame, length, bch) in FRAMES.items():
        parity = bytearray()
        outer = bytearray()
        for index, rate in enumerate(RATES):
            information = length // 15 * (index + 2)
            seed = length + index + 2
            bits = message(information - bch, seed)
            coded = run([atsc3.bch_bb(frame, rate, atsc3.PLP_FEC_BCH)], bits)
            word = run([atsc3.ldpc_bb(frame, rate)], coded)
            assert word[:information] == coded and coded[: len(bits)] == bits
            outer += pack(coded[len(bits) :])
            bits = message(information - 32, seed)
            checked = run([atsc3.bch_bb(frame, rate, atsc3.PLP_FEC_CRC32)], bits)
            outer += pack(checked[len(bits) :])
            parity += pack(word[information:])
        (out / f"parity_{name}.bin").write_bytes(parity)
        (out / f"outer_{name}.bin").write_bytes(outer)


def frame_cells(basic, detail):
    """The first frame's cells and the L1-Detail cell count gr-atsc3 prints. It runs with two
    preamble symbols, as one crashes it."""
    with tempfile.TemporaryFile("w+") as log:
        sys.stdout.flush()
        saved = os.dup(1)
        os.dup2(log.fileno(), 1)
        try:
            cells = run_mapper(basic, detail)
        finally:
            ctypes.CDLL(None).fflush(None)
            os.dup2(saved, 1)
            os.close(saved)
        log.seek(0)
        printed = log.read()
    count = next(int(line.split("=")[1]) for line in printed.splitlines() if "L1-Detail cells" in line)
    return cells, count


def run_mapper(basic, detail):
    top = gr.top_block()
    source = blocks.vector_source_c([0j] * 2 * PLP_CELLS)
    mapper = atsc3.framemapper_cc(
        atsc3.FECFRAME_NORMAL, atsc3.C9_15, atsc3.PLP_FEC_BCH, atsc3.MOD_QPSK,
        atsc3.FFTSIZE_8K, 20, 2, atsc3.GI_5_1024, atsc3.PILOT_SP3_4, atsc3.SPB_0,
        atsc3.SBS_OFF, atsc3.FREQ_PREAMBLE_ONLY, atsc3.TI_MODE_OFF, atsc3.TI_DEPTH_512,
        2, 14, 14, PLP_CELLS, atsc3.LLS_OFF, atsc3.CRED_0, atsc3.FLM_SYMBOL_ALIGNED, 100,
        atsc3.TIF_NOT_INCLUDED, atsc3.MISO_OFF, atsc3.PAPR_OFF, basic, detail,
    )
    mapper.set_min_output_buffer(1 << 20)
    sink = blocks.vector_sink_c()
    top.connect(source, mapper, sink)
    top.run()
    return list(sink.data())


def detail_cells(cells, start, count):
    """L1-Detail cells in coded order: gr-atsc3 spreads them over two preamble symbols."""
    rows = count // 2
    spread = cells[start : start + count]
    out = [0j] * count
    for symbol in range(2):
        for row in range(rows):
            out[row * 2 + symbol] = spread[symbol * rows + row]
    out[2 * rows :] = spread[2 * rows :]
    return out


def labels(cells, qpsk):
    """QPSK cells as their two bit label, other cells as the order their point first appears."""
    if qpsk:
        return bytes(2 * (cell.imag < 0) + (cell.real < 0) for cell in cells)
    seen = {}
    return bytes(seen.setdefault((round(cell.real, 4), round(cell.imag, 4)), len(seen)) for cell in cells)


def signalling(out):
    for mode, basic in enumerate(MODES):
        cells, _ = frame_cells(basic, atsc3.L1_FEC_MODE_3)
        (out / f"l1_basic_{mode + 1}.u8").write_bytes(labels(cells[: BASIC_CELLS[mode]], mode < 3))
    for mode, detail in enumerate(MODES):
        cells, count = frame_cells(atsc3.L1_FEC_MODE_1, detail)
        start = BASIC_CELLS[0]
        (out / f"l1_detail_{mode + 1}.u8").write_bytes(labels(detail_cells(cells, start, count), mode < 3))


def main():
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    codewords(out)
    signalling(out)


if __name__ == "__main__":
    main()
