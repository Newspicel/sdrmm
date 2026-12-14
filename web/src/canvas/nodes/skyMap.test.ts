import { describe, expect, it } from "vitest";
import type { SkyMapCell } from "../../lib/types";
import {
  cellRect,
  cellTitle,
  longitudeTicks,
  meridians,
  parallels,
  skyX,
  valueSpan,
} from "./skyMap";

function cell(longitude_deg: number, latitude_deg: number, value = 1): SkyMapCell {
  return { longitude_deg, latitude_deg, value, seconds: 120, readings: 2 };
}

describe("skyX", () => {
  it("puts zero in the middle and lets longitude rise to the left", () => {
    expect(skyX(0)).toBe(180);
    expect(skyX(90)).toBe(90);
    expect(skyX(270)).toBe(270);
    expect(skyX(180)).toBe(0);
  });
});

describe("cellRect", () => {
  it("places a cell by its centre, north up", () => {
    expect(cellRect(cell(2.5, 2.5), 5)).toEqual({ x: 175, y: 85, size: 5 });
    expect(cellRect(cell(357.5, -87.5), 5)).toEqual({ x: 180, y: 175, size: 5 });
  });

  it("keeps the cells either side of the far meridian on their own edge", () => {
    expect(cellRect(cell(177.5, 0), 5).x).toBe(0);
    expect(cellRect(cell(182.5, 0), 5).x).toBe(355);
  });
});

describe("valueSpan", () => {
  it("spans the faintest to the brightest cell", () => {
    expect(valueSpan([])).toBeNull();
    expect(valueSpan([cell(0, 0, 4), cell(5, 0, 90)])).toEqual({ low: 4, high: 90 });
  });
});

describe("graticule", () => {
  it("leaves the edges to the frame", () => {
    expect(meridians()).toEqual([60, 120, 180, 240, 300]);
    expect(parallels()).toEqual([30, 60, 90, 120, 150]);
  });

  it("counts right ascension in hours", () => {
    expect(longitudeTicks("galactic")).toEqual(["180°", "90°", "0°", "270°", "180°"]);
    expect(longitudeTicks("equatorial")).toEqual(["12h", "6h", "0h", "18h", "12h"]);
  });
});

describe("cellTitle", () => {
  it("says where a cell is and what stands behind it", () => {
    expect(cellTitle(cell(122.5, 2.5, 45.219), "galactic", "K km/s")).toBe(
      "122.5° +2.5°: 45.22 K km/s, 2 in 120 s",
    );
    expect(cellTitle(cell(90, -30, 1.5), "equatorial", "")).toBe("6.00h -30.0°: 1.50, 2 in 120 s");
  });
});
