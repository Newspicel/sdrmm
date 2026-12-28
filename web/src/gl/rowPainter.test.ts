import { afterEach, describe, expect, it, vi } from "vitest";
import { PowerTable, paintRow, RowPainter, type RowStyle, type RowView } from "./rowPainter";

const LEVELS = Uint32Array.from({ length: 256 }, (_, level) => level);
const WHOLE: RowView = { start: 0, width: 1 };
const PEAKS: RowStyle = { shift: 0, signal: 0, spanDb: 0 };

function drawn(bins: number[], width: number, style = PEAKS, view = WHOLE): number[] {
  const out = new Uint32Array(width);
  paintRow(out, 0, width, Uint8Array.from(bins), style, view, LEVELS, new PowerTable());
  return [...out];
}

describe("paintRow", () => {
  it("shows the peak of the bins a pixel covers", () => {
    expect(drawn([1, 9, 3, 4, 200, 6, 7, 8], 2)).toEqual([200, 8]);
    expect(drawn([1, 9, 3, 4, 5, 6, 7, 8], 4)).toEqual([9, 5, 7, 8]);
  });

  it("covers at most 32 bins, so a peak past them stays out", () => {
    const bins = Array.from({ length: 256 }, () => 10);
    bins[64 + 31] = 90;
    expect(drawn(bins, 2)[0]).toBe(90);
    bins[64 + 31] = 10;
    bins[64 + 32] = 90;
    expect(drawn(bins, 2)[0]).toBe(10);
  });

  it("averages power below the signal level and keeps the peak above it", () => {
    const span = 80;
    const style = { shift: 0, signal: 0.5, spanDb: span };
    const [quiet] = drawn([40, 80, 40, 80], 1, style);
    const power = (level: number) => 10 ** (((level / 255) * span) / 10);
    const mean = 10 * Math.log10((power(40) + power(80)) / 2) * (255 / span);
    expect(quiet).toBe(Math.round(mean));
    expect(drawn([40, 200, 40, 200], 1, style)).toEqual([200]);
  });

  it("recomputes the power of a level only for another span", () => {
    const table = new PowerTable();
    const loud = table.of(80)[255];
    expect(loud).toBeCloseTo(1e8, -3);
    expect(table.of(40)[255]).toBeCloseTo(1e4, 0);
    expect(table.of(80)[255]).toBe(loud);
  });

  it("moves a row by its shift and leaves what it never held dark", () => {
    const bins = [10, 20, 30, 40];
    expect(drawn(bins, 4, { ...PEAKS, shift: 0.25 })).toEqual([20, 30, 40, 0]);
    expect(drawn(bins, 4, { ...PEAKS, shift: -0.25 })).toEqual([0, 10, 20, 30]);
  });

  it("blends between bins once a pixel is narrower than one", () => {
    expect(drawn([0, 100], 4)).toEqual([0, 25, 75, 100]);
  });
});

/** A canvas of `rows` that keeps the first pixel of every row put into it. */
function surface(rows: number) {
  const seen = Array.from({ length: rows }, () => -1);
  const ctx = {
    canvas: { width: 1, height: rows },
    createImageData: (width: number, height: number) => ({
      width,
      height,
      data: new Uint8ClampedArray(width * height * 4),
    }),
    putImageData: (
      image: ImageData,
      _x: number,
      y: number,
      _fromX: number,
      _fromY: number,
      _width: number,
      count: number,
    ) => {
      const pixels = new Uint32Array(image.data.buffer);
      for (let row = 0; row < count; row++) {
        seen[y + row] = pixels[row] ?? -1;
      }
    },
  };
  return { ctx: ctx as unknown as CanvasRenderingContext2D, seen };
}

describe("RowPainter", () => {
  afterEach(() => vi.unstubAllGlobals());

  it("draws newest first over both wraps, and stops when its time is up", () => {
    const painter = new RowPainter();
    painter.allocate(1, 64);
    for (let row = 0; row < 64; row++) {
      painter.store(row, Uint8Array.of(row));
    }
    const { ctx, seen } = surface(20);
    const run = { history: 64, writeRow: 5, rows: 20, top: 15 };
    const paint = (from: number, until: number) =>
      painter.paint(ctx, run, from, 20, () => PEAKS, WHOLE, LEVELS, until);

    const reached = paint(0, 0);
    expect(reached).toBe(5);
    expect(seen.slice(15)).toEqual([4, 3, 2, 1, 0]);
    expect(seen[0]).toBe(-1);

    expect(paint(reached, Number.POSITIVE_INFINITY)).toBe(20);
    expect(seen.slice(0, 15)).toEqual([63, 62, 61, 60, 59, 58, 57, 56, 55, 54, 53, 52, 51, 50, 49]);
  });
});
