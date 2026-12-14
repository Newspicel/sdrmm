import { describe, expect, it } from "vitest";
import type { SkySpectrum } from "../../lib/types";
import { levelLabel, spectrumTrace, velocityLabel } from "./skySpectrum";

function spectrum(values: (number | null)[], more: Partial<SkySpectrum> = {}): SkySpectrum {
  return {
    first_hz: 1_420_000_000,
    step_hz: 1_000,
    first_km_s: 100,
    step_km_s: -50,
    lsr: true,
    unit: "kelvin",
    line_from: 0,
    line_to: 0,
    values,
    ...more,
  };
}

describe("spectrumTrace", () => {
  it("runs from the slowest bin on the left to the fastest on the right", () => {
    const trace = spectrumTrace(spectrum([0, 10, 20, 30, 40]), 100, 50);
    expect(trace?.from).toBe(-100);
    expect(trace?.to).toBe(100);
    expect(trace?.path.startsWith("M100.0 50.0")).toBe(true);
    expect(trace?.path.endsWith("L0.0 0.0")).toBe(true);
  });

  it("breaks the line where a bin measured nothing", () => {
    const trace = spectrumTrace(spectrum([1, 2, null, 4, 5]), 100, 50);
    expect(trace?.path.match(/M/g)).toHaveLength(2);
  });

  it("marks the line window and the rest frequency", () => {
    const trace = spectrumTrace(spectrum([0, 1, 5, 1, 0], { line_from: 1, line_to: 4 }), 100, 50);
    expect(trace?.line).toEqual({ x: 25, width: 50 });
    expect(trace?.rest).toBe(50);
  });

  it("has no rest mark when the band does not hold it", () => {
    const trace = spectrumTrace(spectrum([1, 2, 3], { first_km_s: 400 }), 100, 50);
    expect(trace?.rest).toBeNull();
    expect(trace?.line).toBeNull();
  });

  it("keeps a flat spectrum inside the plot", () => {
    const trace = spectrumTrace(spectrum([3, 3, 3]), 100, 50);
    expect(trace?.low).toBe(2.5);
    expect(trace?.high).toBe(3.5);
  });

  it("draws nothing before anything is measured", () => {
    expect(spectrumTrace(spectrum([]), 100, 50)).toBeNull();
    expect(spectrumTrace(spectrum([null, null]), 100, 50)).toBeNull();
  });
});

describe("labels", () => {
  it("signs a velocity and counts a level in its unit", () => {
    expect(velocityLabel(149.6)).toBe("+150 km/s");
    expect(velocityLabel(-149.6)).toBe("-150 km/s");
    expect(levelLabel(12.34, "kelvin")).toBe("12.3 K");
    expect(levelLabel(1.00234, "ratio")).toBe("1.0023");
  });
});
