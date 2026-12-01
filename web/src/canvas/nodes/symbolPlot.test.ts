import { describe, expect, it } from "vitest";
import { trendX } from "./symbolPlot";

const BOX = { x: 10, y: 0, w: 100, h: 50 };

describe("trendX", () => {
  it("ends every series on the now edge", () => {
    expect(trendX(BOX, 5, 5, 4)).toBe(110);
    expect(trendX(BOX, 5, 3, 2)).toBe(110);
  });

  it("keeps a shorter series in step with the longest", () => {
    expect(trendX(BOX, 5, 5, 0)).toBe(10);
    expect(trendX(BOX, 5, 3, 0)).toBe(trendX(BOX, 5, 5, 2));
  });
});
