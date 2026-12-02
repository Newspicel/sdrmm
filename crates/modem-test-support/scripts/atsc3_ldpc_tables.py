"""Writes the ATSC 3.0 LDPC and L1 protection tables from A/322 text.

Usage: python3 atsc3_ldpc_tables.py a322.txt crates/modem/src/atsc3
where a322.txt is `pdftotext -layout` output of ATSC A/322:2024.
"""

import re
import sys
from pathlib import Path

GROUP = 360
LENGTHS = {64800: "long", 16200: "short"}
TYPE_A_M1 = {
    (64800, 2): 1800,
    (64800, 3): 1800,
    (64800, 4): 1800,
    (64800, 5): 1440,
    (64800, 7): 1080,
    (16200, 2): 3240,
    (16200, 3): 1080,
    (16200, 4): 1080,
    (16200, 5): 720,
}
HEAD = re.compile(r"Table A\.(\d)\.(\d+) Rate = (\d+)/15 \(Ninner = (\d+)\)")
ROW = re.compile(r"\d+( \d+)*")


def annex_a(text):
    body = text[text.index("A.1 LDPC CODE MATRICES") : text.index("Annex B: Bit Interleaver")]
    tables = {}
    rows = columns = None

    def flush():
        if columns is not None:
            for column in columns:
                rows.extend(column)
                column.clear()

    for line in body.splitlines():
        head = HEAD.search(line)
        if head:
            flush()
            rows, columns = [], ([], [])
            tables[(int(head.group(4)), int(head.group(3)))] = rows
            continue
        stripped = line.strip()
        if columns is None:
            continue
        if stripped.startswith("ATSC A/322") or "\f" in line:
            flush()
        cells = re.split(r"\s{3,}", stripped) if stripped else []
        if not cells or not all(ROW.fullmatch(cell) for cell in cells):
            continue
        if len(cells) == 1 and " " not in cells[0]:
            continue
        for column, cell in zip(columns, cells):
            column.append([int(value) for value in cell.split()])
    flush()
    return tables


def check_code(length, rate, rows):
    information = length // 15 * rate
    parity = length - information
    first = TYPE_A_M1.get((length, rate))
    expected = (information + (first or 0)) // GROUP
    if len(rows) != expected:
        raise ValueError(f"{rate}/15 {length}: {len(rows)} rows, expected {expected}")
    for index, row in enumerate(rows):
        if len(set(row)) != len(row) or max(row) >= parity:
            raise ValueError(f"{rate}/15 {length}: bad row {index}")
        if first and index >= information // GROUP and min(row) < first:
            raise ValueError(f"{rate}/15 {length}: parity row {index} feeds the staircase")


LABEL = re.compile(r"L1-Basic|L1-Detail|Mode \d|\(all modes\)")


def l1_rows(text, title, stop, lengths, first):
    """The rows of a table whose entries all lie in first..45, after its labels and any
    group count pdftotext pulled into a row."""
    start = text.rindex(title)
    section = text[start + len(title) : text.index(stop, start)]
    rows = []
    for line in section.splitlines():
        words = LABEL.sub(" ", line).split()
        if not words or not all(word.isdigit() for word in words):
            continue
        row = [int(word) for word in words]
        if len(row) - 1 in lengths and row[0] == 45:
            row = row[1:]
        if len(row) in lengths and all(first <= value < 45 for value in row):
            rows.append(row)
    return rows


def shortening(text):
    rows = l1_rows(text, "Table 6.20 Shortening Pattern", "6.5.2.5 LDPC Encoding", (9,), 0)
    sizes = [1, 1, 1, 2, 2, 2, 2, 2]
    patterns = []
    for size in sizes:
        pattern = [value for row in rows[:size] for value in row]
        rows = rows[size:]
        if sorted(pattern) != list(range(len(pattern))):
            raise ValueError(f"shortening pattern {pattern} is no permutation")
        patterns.append(pattern)
    return patterns


def parity_order(text):
    basic = l1_rows(text, "Table 6.21 Group-wise Interleaving", "Table 6.22", (12,), 9)
    detail = l1_rows(text, "Table 6.22 Group-wise Interleaving", "6.5.2.7 Repetition", (13, 14), 18)
    if len(basic) != 9 or len(detail) != 10:
        raise ValueError(f"found {len(basic)} and {len(detail)} parity order rows")
    orders = [sum(basic[i : i + 3], []) for i in range(0, 9, 3)]
    orders += [detail[i] + detail[i + 1] for i in range(0, 10, 2)]
    for index, order in enumerate(orders):
        first = 9 if index < 3 else 18
        if sorted(order) != list(range(first, 45)):
            raise ValueError(f"parity order {index} is no permutation")
    return orders


def rust_slice(values, indent):
    line = ", ".join(map(str, values))
    if len(line) + indent + 4 <= 100:
        return f"&[{line}]"
    pad = " " * (indent + 4)
    out, current = [], ""
    for value in map(str, values):
        candidate = f"{current} {value}," if current else f"{value},"
        if len(pad) + len(candidate) > 100:
            out.append(pad + current)
            current = f"{value},"
        else:
            current = candidate
    out.append(pad + current)
    return "&[\n" + "\n".join(out) + "\n" + " " * indent + "]"


def write_codes(tables, directory):
    source = "ATSC A/322:2024 Annex A"
    for length, name in LENGTHS.items():
        lines = [
            f"//! Parity accumulator addresses from {source}, Ninner = {length}: one row per",
            "//! group of 360 bits, each entry an address in the parity accumulator.",
            "//! Written by crates/modem-test-support/scripts/atsc3_ldpc_tables.py.",
        ]
        for rate in range(2, 14):
            rows = tables[(length, rate)]
            check_code(length, rate, rows)
            lines.append("")
            lines.append(f"pub static R{rate}_15: [&[u16]; {len(rows)}] = [")
            lines.extend(f"    {rust_slice(row, 4)}," for row in rows)
            lines.append("];")
        (directory / f"{name}.rs").write_text("\n".join(lines) + "\n")


def write_l1(patterns, orders, path):
    lines = [
        "//! L1 shortening patterns (Table 6.20) and parity group orders (Tables 6.21, 6.22) from",
        "//! ATSC A/322:2024, L1-Basic first, then L1-Detail modes 1 to 7.",
        "//! Written by crates/modem-test-support/scripts/atsc3_ldpc_tables.py.",
        "",
        f"pub static SHORTENING: [&[u8]; {len(patterns)}] = [",
    ]
    lines.extend(f"    {rust_slice(pattern, 4)}," for pattern in patterns)
    lines += ["];", "", f"pub static PARITY_ORDER: [&[u8]; {len(orders)}] = ["]
    lines.extend(f"    {rust_slice(order, 4)}," for order in orders)
    lines.append("];")
    path.write_text("\n".join(lines) + "\n")


def main():
    text = Path(sys.argv[1]).read_text()
    target = Path(sys.argv[2])
    tables = annex_a(text)
    (target / "ldpc" / "tables").mkdir(parents=True, exist_ok=True)
    write_codes(tables, target / "ldpc" / "tables")
    (target / "l1fec").mkdir(parents=True, exist_ok=True)
    write_l1(shortening(text), parity_order(text), target / "l1fec" / "tables.rs")


if __name__ == "__main__":
    main()
