import { describe, expect, it } from "vitest";
import {
  anchoredTop,
  mergeHeights,
  pickAnchor,
  rowAt,
  rowOffsets,
  windowRange,
  windowSlots,
} from "./rowWindow";

const keys = (count: number, from = 0): string[] =>
  Array.from({ length: count }, (_, i) => `r${from + i}`);

describe("row offsets", () => {
  it("adds measured heights and the estimate for the rest", () => {
    const offsets = rowOffsets(["a", "b", "c"], new Map([["b", 100]]), 20);
    expect([...offsets]).toEqual([0, 20, 120, 140]);
  });

  it("finds the row under a position", () => {
    const offsets = rowOffsets(keys(5), new Map(), 10);
    expect(rowAt(offsets, -5)).toBe(0);
    expect(rowAt(offsets, 0)).toBe(0);
    expect(rowAt(offsets, 19.9)).toBe(1);
    expect(rowAt(offsets, 20)).toBe(2);
    expect(rowAt(offsets, 999)).toBe(4);
  });
});

describe("window range", () => {
  it("draws the rows in view plus the overscan on each side", () => {
    const offsets = rowOffsets(keys(5000), new Map(), 24);
    expect(windowRange(offsets, { top: 2400, height: 240 }, 48)).toEqual({ start: 98, end: 113 });
  });

  it("draws nothing when there are no rows", () => {
    expect(windowRange(rowOffsets([], new Map(), 24), { top: 0, height: 500 }, 48)).toEqual({
      start: 0,
      end: 0,
    });
  });
});

describe("window slots", () => {
  it("stands gaps in for the rows above and below", () => {
    const offsets = rowOffsets(keys(10), new Map(), 10);
    expect(windowSlots(offsets, { start: 3, end: 5 }, null)).toEqual([
      { kind: "gap", key: "gap:0", px: 30 },
      { kind: "row", index: 3 },
      { kind: "row", index: 4 },
      { kind: "gap", key: "gap:5", px: 50 },
    ]);
  });

  it("keeps the opened row drawn while it is out of view", () => {
    const offsets = rowOffsets(keys(10), new Map(), 10);
    expect(windowSlots(offsets, { start: 3, end: 5 }, 8)).toEqual([
      { kind: "gap", key: "gap:0", px: 30 },
      { kind: "row", index: 3 },
      { kind: "row", index: 4 },
      { kind: "gap", key: "gap:5", px: 30 },
      { kind: "row", index: 8 },
      { kind: "gap", key: "gap:9", px: 10 },
    ]);
  });

  it("clamps a range left over from a longer list", () => {
    const offsets = rowOffsets(keys(3), new Map(), 10);
    expect(windowSlots(offsets, { start: 2, end: 40 }, null)).toEqual([
      { kind: "gap", key: "gap:0", px: 20 },
      { kind: "row", index: 2 },
    ]);
  });
});

describe("anchor", () => {
  const before = keys(100);
  const offsets = rowOffsets(before, new Map(), 20);

  it("follows the newest rows at the top when nothing is open", () => {
    expect(pickAnchor(before, offsets, { top: 0, height: 200 }, null)).toBeNull();
  });

  it("holds the top row once the reader has scrolled", () => {
    const view = { top: 410, height: 200 };
    const anchor = pickAnchor(before, offsets, view, null);
    expect(anchor).toEqual({ key: "r20", delta: -10 });
    const after = ["new1", "new2", ...before];
    expect(anchoredTop(anchor, after, rowOffsets(after, new Map(), 20))).toBe(450);
  });

  it("follows the opened row when rows land above it, even at the top", () => {
    const anchor = pickAnchor(before, offsets, { top: 0, height: 200 }, "r3");
    expect(anchor).toEqual({ key: "r3", delta: 60 });
    const after = ["new", ...before];
    expect(anchoredTop(anchor, after, rowOffsets(after, new Map(), 20))).toBe(20);
  });

  it("holds the clicked row, not the one that closed", () => {
    expect(pickAnchor(before, offsets, { top: 0, height: 200 }, "r5")?.key).toBe("r5");
  });

  it("does not hold an opened row scrolled out of view", () => {
    expect(pickAnchor(before, offsets, { top: 0, height: 200 }, "r50")).toBeNull();
  });

  it("keeps the view when a row above grows on measuring", () => {
    const view = { top: 400, height: 200 };
    const anchor = pickAnchor(before, offsets, view, null);
    const measured = rowOffsets(before, new Map([["r0", 60]]), 20);
    expect(anchoredTop(anchor, before, measured)).toBe(440);
  });

  it("lets go once the anchored row is gone", () => {
    expect(anchoredTop({ key: "gone", delta: 0 }, before, offsets)).toBeNull();
  });
});

describe("merge heights", () => {
  it("returns the same map when nothing moved", () => {
    const known = new Map([["a", 24]]);
    expect(mergeHeights(known, new Map([["a", 24.2]]), ["a"])).toBe(known);
  });

  it("drops rows that left once they outnumber the live ones", () => {
    const known = new Map(keys(10).map((key) => [key, 24]));
    const merged = mergeHeights(known, new Map([["x", 30]]), ["x", "r0"]);
    expect([...merged.keys()].toSorted()).toEqual(["r0", "x"]);
  });
});
