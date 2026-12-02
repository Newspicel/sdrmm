"""Time interleaver and L1 references from the gr-atsc3 frame mapper, used only as a black box.

Marker cells (index + 0.25j) go into the frame mapper; where each comes out records the
interleaver's permutation. L1-Basic and L1-Detail are read back from the preamble cells by
searching for a window whose CRC-32 holds.

Usage: python3 atsc3_link_interleaver.py fixtures/atsc3/link  (needs GNU Radio and gr-atsc3;
the frame mapper of gr-atsc3 crashes on some hosts unless run under a debugger such as lldb)
"""

import sys
from pathlib import Path

import numpy as np
from gnuradio import blocks, gr
import atsc3

FRAME = 71162
L1_BASIC_CELLS = 3820
L1_CELLS = 6607
PREAMBLE_SYMBOLS = 2
FEC_CELLS = 2025
UNSET = 0xFFFFFFFF


def prbs(n):
    state = 0xF180
    out = []
    for _ in range(n):
        out.append(((state >> 6) & 0xF0) | ((state >> 3) & 0x08) | ((state >> 1) & 0x06) | (state & 1))
        shifted = (state << 1) & 0xFFFF
        state = ((shifted ^ 0x38CA) | 1) if state >> 15 else shifted
    return bytes(out)

def crc32(data):
    crc = 0xFFFFFFFF
    for byte in data:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ 0x00210801) & 0xFFFFFFFF if crc & 0x80000000 else (crc << 1) & 0xFFFFFFFF
    return crc

def ok(data):
    return crc32(data[:-4]) == int.from_bytes(data[-4:], 'big')

def pack(bits):
    return bytes(int(''.join(map(str, bits[i:i + 8])), 2) for i in range(0, len(bits), 8))

def candidates(cells):
    re = (cells.real < 0).astype(np.uint8)
    im = (cells.imag < 0).astype(np.uint8)
    for swap in (False, True):
        for flip in (0, 1):
            a, b = (im, re) if swap else (re, im)
            bits = np.empty(2 * len(cells), dtype=np.uint8)
            bits[0::2] = a ^ flip
            bits[1::2] = b ^ flip
            yield (swap, flip), bits
            yield (swap, flip, 'lane'), a ^ flip

def find(cells, nbytes, label):
    mask = np.unpackbits(np.frombuffer(prbs(nbytes), dtype=np.uint8))
    n = nbytes * 8
    for conv, bits in candidates(cells):
        for start in range(0, len(bits) - n + 1):
            window = bits[start:start + n] ^ mask
            data = pack(window.tolist())
            if ok(data):
                print(label, conv, start, data.hex())
                return data, start
    print(label, 'not found')
    return None, None


def preamble_l1(frame):
    basic, _ = find(frame[:L1_BASIC_CELLS], 25, "basic")
    detail_bytes = int.from_bytes(basic[6:9], "big") >> 9 & 0x1FFF
    spread = frame[L1_BASIC_CELLS:L1_CELLS]
    rows = len(spread) // PREAMBLE_SYMBOLS
    cells = spread.copy()
    for symbol in range(PREAMBLE_SYMBOLS):
        cells[symbol : rows * PREAMBLE_SYMBOLS : PREAMBLE_SYMBOLS] = spread[symbol * rows : (symbol + 1) * rows]
    detail, _ = find(cells, detail_bytes, "detail")
    return basic + detail


def run(ti, depth, blocks_max, fec_blocks, plp, frames, tiblocks):
    args = [atsc3.FECFRAME_SHORT, atsc3.C9_15, atsc3.PLP_FEC_BCH, atsc3.MOD_256QAM, atsc3.FFTSIZE_8K, 10,
            PREAMBLE_SYMBOLS, atsc3.GI_5_1024, atsc3.PILOT_SP6_2, atsc3.SPB_0, atsc3.SBS_OFF,
            atsc3.FREQ_ALL_SYMBOLS, ti, depth, tiblocks, blocks_max, fec_blocks, plp, atsc3.LLS_OFF,
            atsc3.CRED_0, atsc3.FLM_SYMBOL_ALIGNED, 100, atsc3.TIF_NOT_INCLUDED, atsc3.MISO_OFF,
            atsc3.PAPR_OFF, atsc3.L1_FEC_MODE_1, atsc3.L1_FEC_MODE_1]
    size = plp if plp else fec_blocks * FEC_CELLS
    markers = (np.arange(size * frames, dtype=np.float64) + 0.25j).astype(np.complex64)
    top = gr.top_block()
    source = blocks.vector_source_c(markers.tolist(), False)
    sink = blocks.vector_sink_c()
    top.connect(source, atsc3.framemapper_cc(*args), sink)
    top.run()
    return np.array(sink.data(), dtype=np.complex64), size


def ids(cells):
    marked = np.abs(cells.imag - 0.25) < 1e-6
    return np.where(marked, np.rint(cells.real).astype(np.int64), UNSET).astype("<u4")


def main():
    out = Path(sys.argv[1])
    cells, size = run(atsc3.TI_MODE_HYBRID, atsc3.TI_DEPTH_512, 4, 3, 0, 2, 2)
    frame = cells[FRAME : 2 * FRAME]
    (out / "hti_l1.bin").write_bytes(preamble_l1(frame))
    (out / "hti_cells.u32").write_bytes(ids(frame[L1_CELLS : L1_CELLS + size]).tobytes())
    cells, size = run(atsc3.TI_MODE_CONVOLUTIONAL, atsc3.TI_DEPTH_512, 1, 1, FEC_CELLS * 20, 12, 1)
    window = 4096
    first = cells[L1_CELLS : L1_CELLS + window]
    later = cells[10 * FRAME : 11 * FRAME]
    (out / "cti_l1.bin").write_bytes(preamble_l1(later))
    (out / "cti_cells.u32").write_bytes(ids(np.concatenate([first, later[L1_CELLS : L1_CELLS + window]])).tobytes())


if __name__ == "__main__":
    main()
