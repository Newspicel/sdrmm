"""Rust tables for the ATSC 3.0 bit interleaver and constellations, read from A/322.

Usage: python3 atsc3_bicm_tables.py a322.txt crates/modem/src/atsc3
(the text comes from pdftotext -layout a322.pdf).
"""

import math
import re
import sys
from pathlib import Path

RATES = ["2/15", "3/15", "4/15", "5/15", "6/15", "7/15",
         "8/15", "9/15", "10/15", "11/15", "12/15", "13/15"]
LONG_MODS = ["QPSK", "16QAM", "64QAM", "256QAM", "1024QAM", "4096QAM"]
SHORT_MODS = LONG_MODS[:4]
INT = re.compile(r"^\d+$")
RATE = re.compile(r"^\d+/15$")
GENERATOR = "`crates/modem-test-support/scripts/atsc3_bicm_tables.py`"


def find(lines, pattern, start=0):
    rx = re.compile(pattern)
    for i in range(start, len(lines)):
        if rx.search(lines[i]) and "...." not in lines[i]:
            return i
    raise SystemExit(f"missing {pattern}")


def page_noise(line):
    s = line.strip()
    return s.startswith("ATSC A/322") or (INT.match(s) is not None and len(s) <= 3)


def permutation_tables(lines, annex, mods, groups):
    tables = {}
    for n, mod in enumerate(mods, 1):
        start = find(lines, rf"Table B\.{annex}\.{n} {mod} \(")
        if n < len(mods):
            end = find(lines, rf"Table B\.{annex}\.{n + 1} ", start + 1)
        elif annex == 1:
            end = find(lines, r"B\.2 PERMUTATION SEQUENCES", start)
        else:
            end = find(lines, r"Annex C: Constellation", start)
        numbers, rates = [], []
        for line in lines[start + 1:end]:
            if page_noise(line):
                continue
            for token in line.split():
                if INT.match(token):
                    numbers.append(int(token))
                elif RATE.match(token):
                    rates.append(token)
        header, body = numbers[:groups], numbers[groups:]
        if header != list(range(groups)):
            raise SystemExit(f"B.{annex}.{n}: header is not 0..{groups}")
        if len(body) != groups * len(rates) or rates != RATES:
            raise SystemExit(f"B.{annex}.{n}: {len(body)} numbers for rates {rates}")
        for r, rate in enumerate(rates):
            perm = body[r * groups:(r + 1) * groups]
            if sorted(perm) != list(range(groups)):
                raise SystemExit(f"B.{annex}.{n} {rate}: not a permutation")
            tables[(mod, rate)] = perm
    return tables


def block_types(lines, title, mods):
    start = find(lines, title)
    out = {}
    for line in lines[start:start + 14]:
        tokens = line.split()
        if tokens and tokens[0] in ("2", "4", "6", "8", "10", "12") and len(tokens) == 13:
            out[int(tokens[0])] = tokens[1:]
    if sorted(out) != [2 * (m + 1) for m in range(len(mods))]:
        raise SystemExit(f"{title}: rows {sorted(out)}")
    for row in out.values():
        if any(t not in ("A", "B") for t in row):
            raise SystemExit(f"{title}: bad entry {row}")
    return out


def complex_rows(lines, title, count):
    start = find(lines, title)
    rows = {}
    rx = re.compile(r"^w(\d+)$")
    i = start + 1
    while len(rows) < count:
        tokens = lines[i].split()
        if tokens and rx.match(tokens[0]):
            values = []
            for t in tokens[1:]:
                m = re.match(r"^(\d\.\d{4})\+j(\d\.\d{4})$", t)
                if not m:
                    raise SystemExit(f"{title}: bad value {t}")
                values.append((m.group(1), m.group(2)))
            if len(values) != 6:
                raise SystemExit(f"{title}: row {tokens[0]} has {len(values)} values")
            rows[int(rx.match(tokens[0]).group(1))] = values
        i += 1
    return [[rows[k][c] for k in range(count)] for c in range(6)]


def real_rows(lines, title, count):
    start = find(lines, title)
    rows = {}
    rx = re.compile(r"^u(\d+)$")
    i = start + 1
    while len(rows) < count:
        tokens = lines[i].split()
        if tokens and rx.match(tokens[0]):
            if len(tokens) != 7 or not all(re.match(r"^\d\.\d{4}$", t) for t in tokens[1:]):
                raise SystemExit(f"{title}: bad row {tokens}")
            rows[int(rx.match(tokens[0]).group(1))] = tokens[1:]
        i += 1
    return [[rows[k][c] for k in range(count)] for c in range(6)]


def gray(n):
    return n ^ (n >> 1)


def check_labels(lines, title, bits):
    """Checks the labelling rule the Rust code uses: the sign bit, then the index k of u_k
    as gray(levels - 1 - k). Columns pdftotext garbles are skipped, the rest must agree."""
    start = find(lines, title)
    levels = 1 << (bits - 1)
    checked = 0
    block = []
    for line in lines[start + 1:start + 80]:
        tokens = line.split()
        if not tokens:
            continue
        if tokens[0] == "Table":
            break
        if re.match(r"^y\d+,s$", tokens[0]):
            block.append(tokens[1:])
            continue
        if tokens[0] not in ("Re(zs)", "Im(zs)"):
            continue
        values, rows, block = tokens[1:], block, []
        if len(rows) != bits:
            raise SystemExit(f"{title}: {len(rows)} label rows")
        for c, value in enumerate(values):
            if any(len(r) != len(values) or r[c] not in ("0", "1") for r in rows):
                continue
            column = [r[c] for r in rows]
            k = int(value.lstrip("-u"))
            sign = int(column[0])
            magnitude = int("".join(column[1:]), 2)
            if sign != int(value.startswith("-")) or magnitude != gray(levels - 1 - k):
                raise SystemExit(f"{title}: column {c} {column} is not {value}")
            checked += 1
    if checked < levels:
        raise SystemExit(f"{title}: only {checked} columns readable")
    return checked


def ldm_table(lines):
    start = find(lines, r"Table 6\.16 Scaling and Normalizing")
    out = []
    rx = re.compile(r"(\+?\d+\.\d) dB\s+(\d\.\d{7})\s+(\d\.\d{7})")
    for line in lines[start:start + 30]:
        for m in rx.finditer(line):
            out.append((float(m.group(1)), m.group(2), m.group(3)))
    out.sort()
    if len(out) != 31:
        raise SystemExit(f"Table 6.16: {len(out)} rows")
    for db, alpha, beta in out:
        a = 10 ** (-db / 20)
        b = 1 / math.sqrt(1 + a * a)
        if abs(a - float(alpha)) > 6e-8 or abs(b - float(beta)) > 6e-8:
            raise SystemExit(f"Table 6.16: {db} dB {alpha} {beta} vs {a} {b}")
    return out


def rust_u8_table(name, tables, mods, groups):
    out = [f"pub(super) static {name}: [[[u8; {groups}]; 12]; {len(mods)}] = ["]
    for mod in mods:
        out.append("    [")
        for rate in RATES:
            out.append("        [")
            values = tables[(mod, rate)]
            for k in range(0, groups, 20):
                out.append("            " + ", ".join(str(v) for v in values[k:k + 20]) + ",")
            out.append("        ],")
        out.append("    ],")
    out.append("];")
    return "\n".join(out)


def rust_types(name, types, mods):
    rows = []
    for m in range(len(mods)):
        rows.append("    [")
        for t in types[2 * (m + 1)]:
            rows.append(f"        BlockType::{t},")
        rows.append("    ],")
    return f"pub(super) static {name}: [[BlockType; 12]; {len(mods)}] = [\n" + "\n".join(rows) + "\n];"


def interleave_tables(lines):
    long = permutation_tables(lines, 1, LONG_MODS, 180)
    short = permutation_tables(lines, 2, SHORT_MODS, 45)
    long_types = block_types(lines, r"Table 6\.8 Block Interleaver Type", LONG_MODS)
    short_types = block_types(lines, r"Table 6\.9 Block Interleaver Type", SHORT_MODS)
    return "\n\n".join([
        "//! Group-wise interleaving orders from ATSC A/322 annex B and block interleaver types from\n"
        f"//! tables 6.8 and 6.9, generated by {GENERATOR}. Indexed by\n"
        "//! modulation, then code rate.\n\nuse super::BlockType;",
        rust_types("LONG_TYPES", long_types, LONG_MODS),
        rust_types("SHORT_TYPES", short_types, SHORT_MODS),
        rust_u8_table("LONG", long, LONG_MODS, 180),
        rust_u8_table("SHORT", short, SHORT_MODS, 45),
    ]) + "\n"


def rust_complex(name, columns):
    count = len(columns[0])
    out = [f"pub(super) static {name}: [[[f32; 2]; {count}]; 12] = ["]
    for column in columns:
        out.append("    [")
        for re_, im in column:
            out.append(f"        [{re_}, {im}],")
        out.append("    ],")
    out.append("];")
    return "\n".join(out)


def rust_real(name, columns):
    count = len(columns[0])
    out = [f"pub(super) static {name}: [[f32; {count}]; 12] = ["]
    for column in columns:
        out.append("    [")
        for k in range(0, count, 8):
            out.append("        " + ", ".join(column[k:k + 8]) + ",")
        out.append("    ],")
    out.append("];")
    return "\n".join(out)


def constellation_tables(lines):
    def both(kind, first, second, count):
        return kind(lines, first, count) + kind(lines, second, count)

    q16 = both(complex_rows, r"Table C\.1\.2 16QAM", r"Table C\.1\.3 16QAM", 4)
    q64 = both(complex_rows, r"Table C\.1\.4 64QAM", r"Table C\.1\.5 64QAM", 16)
    q256 = both(complex_rows, r"Table C\.1\.6 256QAM", r"Table C\.1\.7 256QAM", 64)
    q1k = both(real_rows, r"Table C\.1\.8 1024QAM", r"Table C\.1\.9 1024QAM", 16)
    q4k = both(real_rows, r"Table C\.1\.10 4096QAM", r"Table C\.1\.11 4096QAM", 32)
    for table, bits in [("1", 5), ("2", 5), ("3", 6), ("4", 6)]:
        check_labels(lines, rf"Table C\.3\.{table} Constellation", bits)
    return "\n\n".join([
        "//! Non-uniform constellation positions from ATSC A/322 annex C, tables C.1.2 to C.1.11,\n"
        f"//! generated by {GENERATOR}. One row per code rate from\n"
        "//! 2/15: a 2D row is the first quadrant `w`, a 1D row the positive levels `u`.",
        rust_complex("QAM16", q16),
        rust_complex("QAM64", q64),
        rust_complex("QAM256", q256),
        rust_real("QAM1024", q1k),
        rust_real("QAM4096", q4k),
    ]) + "\n"


def main():
    lines = Path(sys.argv[1]).read_text().split("\n")
    out = Path(sys.argv[2])
    ldm = ldm_table(lines)
    (out / "interleave").mkdir(parents=True, exist_ok=True)
    (out / "constellation").mkdir(parents=True, exist_ok=True)
    (out / "interleave" / "tables.rs").write_text(interleave_tables(lines))
    (out / "constellation" / "tables.rs").write_text(constellation_tables(lines))
    print("Table 6.16 matches alpha = 10^(-dB/20), beta = 1/sqrt(1 + alpha^2):")
    print(", ".join(f"({db}, {a}, {b})" for db, a, b in ldm))


if __name__ == "__main__":
    main()
