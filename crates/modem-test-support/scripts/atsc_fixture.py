#!/usr/bin/env python3
"""Cuts an 8-VSB fixture from a raw ATSC capture and the transport stream it carries.

Usage:
  atsc_fixture.py iq RAW.dat RATE START SECONDS STEM
      RAW.dat: interleaved int8 I/Q centred on the channel at RATE samples a second.
      Writes STEM.sigmf-data (ci16_le at the 8-VSB symbol rate) and STEM.sigmf-meta.
  atsc_fixture.py ts DECODED.ts STREAM.ts OUT.ts
      Writes the run of STREAM.ts that the packets in DECODED.ts were found in.

Resampling is a Kaiser windowed sinc, flat to 2.98 MHz and 80 dB down from 3.25 MHz, so the
adjacent channels go; needs NumPy only.
"""

import hashlib
import json
import sys
from fractions import Fraction

import numpy as np

SYMBOL_RATE = Fraction(4_500_000 * 684, 286)
PASS_HZ = 2.98e6
STOP_HZ = 3.25e6
ATTENUATION_DB = 80.0
OUTPUT_SCALE = 64.0
# Packets kept either side of the decoded run, so a receiver that settles sooner or later
# still finds its own.
MARGIN = 64
CHUNK = 65_536


def kaiser_beta(attenuation):
    return 0.1102 * (attenuation - 8.7)


def prototype(rate, phases):
    """Taps per phase, for each fractional delay k / phases, as rows."""
    transition = (STOP_HZ - PASS_HZ) / rate
    half = int(np.ceil((ATTENUATION_DB - 8.0) / (2.285 * 2 * np.pi * transition) / 2))
    cutoff = (PASS_HZ + STOP_HZ) / 2 / rate
    offsets = np.arange(-half + 1, half + 1)
    fraction = np.arange(phases)[:, None] / phases
    t = offsets[None, :] - fraction
    window = np.i0(kaiser_beta(ATTENUATION_DB) * np.sqrt(np.clip(1 - (t / half) ** 2, 0, 1)))
    taps = 2 * cutoff * np.sinc(2 * cutoff * t) * window / np.i0(kaiser_beta(ATTENUATION_DB))
    return offsets, taps / taps.sum(axis=1, keepdims=True)


def resample(x, rate):
    step = Fraction(rate) / SYMBOL_RATE
    offsets, taps = prototype(rate, step.denominator)
    count = int((len(x) - 2 * len(offsets)) / step)
    out = np.empty(count, dtype=np.complex64)
    for start in range(0, count, CHUNK):
        m = np.arange(start, min(count, start + CHUNK))
        numerator = m * step.numerator
        base = numerator // step.denominator + len(offsets)
        phase = numerator % step.denominator
        window = x[base[:, None] + offsets[None, :]]
        out[m] = np.sum(window * taps[phase], axis=1)
    return out


def iq(raw, rate, start, seconds, stem):
    rate = float(rate)
    first = int(float(start) * rate)
    count = int(float(seconds) * rate) + 4096
    data = np.fromfile(raw, dtype=np.int8, count=2 * count, offset=2 * first).astype(np.float32)
    x = data[0::2] + 1j * data[1::2]
    y = resample(x, rate) * OUTPUT_SCALE
    pairs = np.empty(2 * len(y), dtype="<i2")
    pairs[0::2] = np.clip(np.round(y.real), -32768, 32767)
    pairs[1::2] = np.clip(np.round(y.imag), -32768, 32767)
    pairs.tofile(stem + ".sigmf-data")
    digest = hashlib.sha256(open(raw, "rb").read()).hexdigest()
    meta = {
        "global": {
            "core:datatype": "ci16_le",
            "core:version": "1.2.6",
            "core:sample_rate": float(SYMBOL_RATE),
            "core:recorder": "SDRmm",
            "core:description": "WCVB-TV Boston 8-VSB off air, from the MathWorks ATSC data set",
        },
        "captures": [{"core:sample_start": 0}],
        "annotations": [
            {
                "core:sample_start": 0,
                "core:sample_count": len(y),
                "core:comment": (
                    f"WCVB_Captured_IQ_int8.dat (sha256 {digest}), {seconds} s from {start} s, "
                    f"int8 at {rate:.0f} S/s resampled with "
                    "crates/modem-test-support/scripts/atsc_fixture.py, scaled by 64"
                ),
            }
        ],
    }
    with open(stem + ".sigmf-meta", "w") as out:
        json.dump(meta, out, indent=2)
        out.write("\n")


def ts(decoded, stream, out):
    found = np.fromfile(decoded, dtype=np.uint8).reshape(-1, 188)
    truth = np.fromfile(stream, dtype=np.uint8).reshape(-1, 188)
    places = {}
    for at, packet in enumerate(truth):
        places.setdefault(packet.tobytes(), []).append(at)
    unique = [places[p.tobytes()][0] for p in found if len(places.get(p.tobytes(), [])) == 1]
    first, last = max(min(unique) - MARGIN, 0), min(max(unique) + MARGIN, len(truth) - 1)
    truth[first : last + 1].tofile(out)
    print(f"stream packets {first} to {last}")


if __name__ == "__main__":
    mode, *args = sys.argv[1:]
    {"iq": iq, "ts": ts}[mode](*args)
