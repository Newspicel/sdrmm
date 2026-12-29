import { describe, expect, it } from "vitest";
import { FULL_VIEW } from "../../components/spectrumView";
import type { AtlasPanorama, Emitter } from "../../lib/types";
import {
  busyBins,
  hzView,
  leastShare,
  levelSpan,
  MAP_W,
  marksIn,
  presence,
  shareView,
  tickMarks,
  tracePath,
} from "./atlasMap";

const BAND = { startHz: 100e6, stopHz: 200e6 };

const PANORAMA: AtlasPanorama = {
  first_hz: 100e6,
  step_hz: 25e6,
  latest: [-92, null, -41, -88],
  hold: [-90, null, -35, -80],
  occupancy: [0, null, 0.75, 0],
};

function emitter(over: Partial<Emitter>): Emitter {
  return {
    id: 1,
    frequency_hz: 150e6,
    bandwidth_hz: 12_500,
    modulation: "fm",
    label: "FM",
    snr_db: 20,
    first_seen: "2026-12-29T10:00:00Z",
    last_seen: "2026-12-29T11:00:00Z",
    rounds_seen: 3,
    rounds_looked: 5,
    state: "known",
    ...over,
  };
}

describe("views", () => {
  it("turns a share of the band into Hz and back", () => {
    const half = { start: 0.25, end: 0.75 };
    expect(hzView(BAND, FULL_VIEW)).toEqual(BAND);
    expect(hzView(BAND, half)).toEqual({ startHz: 125e6, stopHz: 175e6 });
    expect(shareView(BAND, { startHz: 125e6, stopHz: 175e6 })).toEqual(half);
  });

  it("keeps a stretch that reaches past the band inside it", () => {
    expect(shareView(BAND, { startHz: 50e6, stopHz: 150e6 })).toEqual({ start: 0, end: 0.5 });
    expect(shareView(BAND, { startHz: 300e6, stopHz: 400e6 })).toEqual(FULL_VIEW);
  });

  it("closes in to a channel, however wide the band", () => {
    expect(leastShare(BAND)).toBe(1e-4);
    expect(leastShare({ startHz: 100e6, stopHz: 100.005e6 })).toBe(1);
  });

  it("labels round frequencies as finely as they are apart", () => {
    expect(tickMarks(BAND, FULL_VIEW).map((tick) => tick.label)).toEqual([
      "100",
      "120",
      "140",
      "160",
      "180",
      "200",
    ]);
    const close = tickMarks(BAND, { start: 0.45, end: 0.46 });
    expect(close.map((tick) => tick.label)).toEqual([
      "145.0",
      "145.2",
      "145.4",
      "145.6",
      "145.8",
      "146.0",
    ]);
    expect(close[1]?.at).toBeCloseTo(0.2);
  });
});

describe("panorama", () => {
  it("spans the traces on whole tens of dB", () => {
    expect(levelSpan(PANORAMA)).toEqual({ floor: -100, ceil: -30 });
    expect(levelSpan({ ...PANORAMA, latest: [-90], hold: [-89] })).toEqual({
      floor: -90,
      ceil: -70,
    });
    expect(levelSpan({ ...PANORAMA, latest: [null], hold: [] })).toBeNull();
    expect(levelSpan(null)).toBeNull();
  });

  it("breaks a trace where a bin was never swept", () => {
    const path = tracePath(PANORAMA.latest, PANORAMA, BAND, { floor: -100, ceil: -30 });
    expect(path.match(/M/g)).toHaveLength(2);
    expect(path.startsWith("M0 ")).toBe(true);
    expect(path).toContain(`H${MAP_W}`);
    expect(path).toContain("M500 ");
    expect(path).toContain("L750 ");
  });

  it("marks only the bins that were busy", () => {
    expect(busyBins(PANORAMA, BAND)).toEqual([{ x: 500, width: 250, share: 0.75 }]);
    expect(busyBins(null, BAND)).toEqual([]);
  });
});

describe("signals", () => {
  it("draws those in view, never too thin to hit", () => {
    const marks = marksIn(
      [
        emitter({}),
        emitter({ id: 2, frequency_hz: 250e6 }),
        emitter({ id: 3, bandwidth_hz: 10e6 }),
      ],
      BAND,
    );
    expect(marks.map((mark) => mark.emitter.id)).toEqual([1, 3]);
    expect(marks[0]).toMatchObject({ x: 498.5, width: 3 });
    expect(marks[1]).toMatchObject({ x: 450, width: 100 });
  });

  it("weighs presence like the atlas does", () => {
    expect(presence(emitter({}))).toBe(0.5);
    expect(presence(emitter({ rounds_seen: 0, rounds_looked: 0 }))).toBe(0);
  });
});
