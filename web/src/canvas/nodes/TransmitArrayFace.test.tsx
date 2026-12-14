import { describe, expect, it } from "vitest";
import type { PatchNode, TransmitArrayStatus } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { deviceSet, placed } from "../../test/fixtures";
import { TransmitArrayFace } from "./TransmitArrayFace";
import {
  antennasOf,
  arrayFrequencyOf,
  beamOf,
  calText,
  canCalibrate,
  transmitArrayStatusOf,
} from "./transmitArray";

const BEAM: PatchNode = placed("beam", { kind: "transmit_array", data: {} });

const LIVE: TransmitArrayStatus = {
  node: "beam",
  lanes: [0, 1],
  beam: {
    pattern: [255, 128, 0, 128],
    steer_deg: 30,
    nulls_deg: [90],
    weights: [
      { amplitude_db: 0, phase_deg: 0 },
      { amplitude_db: -1.9, phase_deg: -40 },
    ],
  },
  calibrated: true,
};

function armed(array: TransmitArrayStatus) {
  return deviceSet({
    transmit: {
      node: "tx",
      phase: "idle",
      frequency_hz: 433e6,
      sample_rate: 1e6,
      settings: { frequency_hz: null, level_db: -3, timeout_s: 180 },
      samples: 0,
      bursts: 0,
      underruns: 0,
      array,
    },
  });
}

function drawn(array: TransmitArrayStatus | null): string {
  return renderFace(TransmitArrayFace, BEAM, {
    graph: { nodes: [BEAM], edges: [] },
    resolved: null,
    devices: array === null ? undefined : new Map([["radio", armed(array)]]),
  });
}

const CALIBRATE = /<button[^>]*title="Sends a tone[^"]*"[^>]*>/;

describe("TransmitArrayFace", () => {
  it("keeps its shape and holds Calibrate back while nothing is armed", () => {
    const html = drawn(null);
    expect(html).toContain('aria-label="Beam pattern"');
    expect(html).toContain(">Beam<");
    expect(html).toContain(">Trim<");
    expect(html.match(CALIBRATE)?.[0]).toContain("disabled");
    expect(html).not.toContain("Wire");
  });

  it("draws the live beam, its aim and where its chains come from", () => {
    const html = drawn(LIVE);
    expect(html).toContain("30.0°");
    expect(html).toContain(">Measured<");
    expect(html).toContain('aria-label="Lane 2 weight"');
  });

  it("says why a beam is muted", () => {
    const html = drawn({ ...LIVE, error: "A null sits in the beam" });
    expect(html).toContain("A null sits in the beam");
  });
});

describe("transmit array state", () => {
  it("finds the array by the node its transmitter sends through", () => {
    const sets = [deviceSet(), armed(LIVE)];
    expect(transmitArrayStatusOf(sets, "beam")).toBe(LIVE);
    expect(transmitArrayStatusOf(sets, "other")).toBeNull();
    expect(arrayFrequencyOf(sets, "beam")).toBe(433e6);
    expect(arrayFrequencyOf(sets, "other")).toBeNull();
  });

  it("counts no antennas on an unresolved patch", () => {
    expect(antennasOf(null, "beam")).toBe(0);
  });

  it("draws an idle beam with a silent bar per antenna", () => {
    const idle = beamOf(null, 2, [45]);
    expect(idle.pattern).toEqual([]);
    expect(idle.nulls_deg).toEqual([45]);
    expect(idle.weights).toHaveLength(2);
    expect(beamOf(LIVE, 2, [])).toBe(LIVE.beam);
  });

  it("names the calibration's progress, then where the chains come from", () => {
    expect(calText(null)).toBe("Trim");
    expect(calText({ ...LIVE, calibrated: false })).toBe("Trim");
    expect(calText(LIVE)).toBe("Measured");
    expect(calText({ ...LIVE, calibrating: { step: 3, steps: 6 } })).toBe("3/6");
  });

  it("calibrates only an armed array with a probe, one run at a time", () => {
    expect(canCalibrate(null, true)).toBe(false);
    expect(canCalibrate(LIVE, false)).toBe(false);
    expect(canCalibrate(LIVE, true)).toBe(true);
    expect(canCalibrate({ ...LIVE, calibrating: { step: 1, steps: 6 } }, true)).toBe(false);
  });
});
