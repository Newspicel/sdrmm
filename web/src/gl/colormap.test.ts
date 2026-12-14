import { describe, expect, it } from "vitest";
import {
  COLORMAPS,
  DEFAULT_CUSTOM,
  hexToRgb,
  LUT_SIZE,
  paletteLut,
  rgbToHex,
  sampleColormap,
  samplePalette,
} from "./colormap";

describe("sampleColormap", () => {
  it("stays inside the unit cube across every ramp", () => {
    for (const map of COLORMAPS) {
      for (let i = 0; i <= 64; i++) {
        for (const channel of sampleColormap(map, i / 64)) {
          expect(channel).toBeGreaterThanOrEqual(0);
          expect(channel).toBeLessThanOrEqual(1);
        }
      }
    }
  });

  it("clamps out-of-range and non-finite inputs to the ramp's ends", () => {
    expect(sampleColormap("gray", -1)).toEqual(sampleColormap("gray", 0));
    expect(sampleColormap("gray", 2)).toEqual(sampleColormap("gray", 1));
    expect(sampleColormap("gray", Number.NaN)).toEqual(sampleColormap("gray", 0));
  });

  it("reads classic's endpoints as its first and last stop", () => {
    expect(sampleColormap("classic", 0)).toEqual([0, 0, 0.12549]);
    expect(sampleColormap("classic", 1)).toEqual([0.2902, 0, 0]);
  });

  it("rises monotonically through gray", () => {
    let previous = -1;
    for (let i = 0; i <= 32; i++) {
      const [value] = sampleColormap("gray", i / 32);
      expect(value).toBeGreaterThan(previous);
      previous = value;
    }
  });

  it("gives every ramp a distinct midpoint", () => {
    const seen = new Set(COLORMAPS.map((map) => sampleColormap(map, 0.5).join()));
    expect(seen.size).toBe(COLORMAPS.length);
  });
});

describe("paletteLut", () => {
  it("fills 256 opaque RGBA entries matching samplePalette", () => {
    for (const map of COLORMAPS) {
      const lut = paletteLut(map);
      expect(lut.length).toBe(LUT_SIZE * 4);
      for (const index of [0, 64, 128, 255]) {
        const [r, g, b] = sampleColormap(map, index / (LUT_SIZE - 1));
        expect([
          lut[index * 4],
          lut[index * 4 + 1],
          lut[index * 4 + 2],
          lut[index * 4 + 3],
        ]).toEqual([Math.round(r * 255), Math.round(g * 255), Math.round(b * 255), 255]);
      }
    }
  });

  it("writes into a caller buffer and supports custom stops", () => {
    const out = new Uint8Array(LUT_SIZE * 4);
    const stops = [
      [1, 0, 0],
      [0, 0, 1],
    ] as const;
    expect(paletteLut(stops, out)).toBe(out);
    expect([...out.subarray(0, 4)]).toEqual([255, 0, 0, 255]);
    expect([...out.subarray((LUT_SIZE - 1) * 4, LUT_SIZE * 4)]).toEqual([0, 0, 255, 255]);
  });
});

describe("samplePalette", () => {
  it("reads a named ramp like sampleColormap", () => {
    expect(samplePalette("viridis", 0.3)).toEqual(sampleColormap("viridis", 0.3));
  });

  it("blends custom stops linearly", () => {
    const stops = [
      [0, 0, 0],
      [1, 0, 0],
      [1, 1, 1],
    ] as const;
    expect(samplePalette(stops, 0)).toEqual([0, 0, 0]);
    expect(samplePalette(stops, 0.25)).toEqual([0.5, 0, 0]);
    expect(samplePalette(stops, 0.5)).toEqual([1, 0, 0]);
    expect(samplePalette(stops, 2)).toEqual([1, 1, 1]);
  });

  it("produces an opaque LUT for custom stops", () => {
    const lut = paletteLut(DEFAULT_CUSTOM);
    expect(lut.length).toBe(LUT_SIZE * 4);
    expect(lut[3]).toBe(255);
  });
});

describe("hex colours", () => {
  it("round-trips through rgb", () => {
    for (const hex of ["#000000", "#ffffff", "#1e90ff", "#c60000"]) {
      const rgb = hexToRgb(hex);
      expect(rgb).not.toBeNull();
      expect(rgb !== null && rgbToHex(rgb)).toBe(hex);
    }
  });

  it("rejects anything but #rrggbb", () => {
    expect(hexToRgb("#fff")).toBeNull();
    expect(hexToRgb("1e90ff")).toBeNull();
    expect(hexToRgb("#1e90fg")).toBeNull();
  });
});
