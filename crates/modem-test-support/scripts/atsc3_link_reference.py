"""Baseband packet and ALP references from gr-atsc3, used only as a black box.

Usage: python3 atsc3_link_reference.py fixtures/atsc3/link  (needs GNU Radio and gr-atsc3)
"""

import sys
import time
from pathlib import Path

from gnuradio import blocks, gr
import atsc3

PACKET = 188
NULL = bytes([0x47, 0x1F, 0xFF, 0x10]) + bytes([0xFF] * 184)


def transport(count):
    """Two PIDs with counting CCs and pseudo-random payloads, null packets in runs."""
    state = 0x2545F491
    counters = {0x100: 0, 0x101: 0}
    packets = []
    for index in range(count):
        if index % 5 in (3, 4) or index % 17 == 0:
            packets.append(NULL)
            continue
        pid = 0x100 + index % 2
        header = bytes([0x47, 0x40 | pid >> 8, pid & 0xFF, 0x10 | counters[pid]])
        counters[pid] = (counters[pid] + 1) % 16
        body = bytearray()
        for _ in range(PACKET - 4):
            state = (state * 1103515245 + 12345) & 0x7FFFFFFF
            body.append(state >> 16 & 0xFF)
        packets.append(header + bytes(body))
    return b"".join(packets)


def run(stream, framesize, rate, lls, seconds):
    top = gr.top_block()
    source = blocks.vector_source_b(list(stream), False)
    throttle = blocks.throttle(gr.sizeof_char, len(stream) / seconds)
    header = atsc3.alpbbheader_bb(framesize, rate, lls, atsc3.LLS_ONE_SERVICE)
    scrambler = atsc3.bbscrambler_bb(framesize, rate, atsc3.PLP_FEC_BCH)
    sink = blocks.vector_sink_b()
    top.connect(source, throttle, header, scrambler, sink)
    top.start()
    time.sleep(seconds + 0.5)
    settled = -1
    while settled != len(sink.data()):
        settled = len(sink.data())
        time.sleep(0.5)
    top.stop()
    top.wait()
    bits = sink.data()
    return bytes(
        sum(bit << (7 - shift) for shift, bit in enumerate(bits[at : at + 8]))
        for at in range(0, len(bits) - len(bits) % 8, 8)
    )


def main():
    out = Path(sys.argv[1])
    cases = [
        ("short_9_15_lls", atsc3.FECFRAME_SHORT, atsc3.C9_15, atsc3.LLS_ON, 300, 2.6),
        ("long_13_15", atsc3.FECFRAME_NORMAL, atsc3.C13_15, atsc3.LLS_OFF, 320, 0.2),
    ]
    for name, framesize, rate, lls, count, seconds in cases:
        stream = transport(count)
        (out / f"{name}.bb").write_bytes(run(stream, framesize, rate, lls, seconds))


if __name__ == "__main__":
    main()
