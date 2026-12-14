import { afterEach, describe, expect, it } from "vitest";
import { useSkyMapStore, useSpectrometerStore, useStarTrackerStore } from "../../lib/sky";
import type { PatchNode, SkySpectrum } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { SkyMapFace } from "./SkyMapFace";
import { SpectrometerFace } from "./SpectrometerFace";
import { StarTrackerFace } from "./StarTrackerFace";

const SPEC: PatchNode = placed("spec", { kind: "spectrometer", data: {} });
const RUNNING: PatchNode = placed("spec", { kind: "spectrometer", data: { running: true } });
const TRACKER: PatchNode = placed("star", { kind: "star_tracker", data: {} });
const MAP: PatchNode = placed("map", { kind: "sky_map", data: {} });

const SPECTRUM: SkySpectrum = {
  first_hz: 1_420_000_000,
  step_hz: 1_000,
  first_km_s: 100,
  step_km_s: -50,
  lsr: true,
  unit: "kelvin",
  line_from: 1,
  line_to: 4,
  values: [0, 1, 40, 1, 0],
};

const POINTING = {
  azimuth_deg: 90,
  elevation_deg: 45,
  ra_deg: 350.85,
  dec_deg: 58.8,
  longitude_deg: 111.7,
  latitude_deg: -2.1,
};

function render(face: typeof SkyMapFace, node: PatchNode): string {
  return renderFace(face, node, {
    graph: { nodes: [node], edges: [] },
    resolved: null,
    inspected: true,
  });
}

afterEach(() => {
  useSpectrometerStore.getState().reset();
  useStarTrackerStore.getState().reset();
  useSkyMapStore.getState().reset();
});

describe("SpectrometerFace", () => {
  it("keeps its plot and offers to start before anything is measured", () => {
    const markup = render(SpectrometerFace, SPEC);
    expect(markup).toContain('aria-label="Spectrum by velocity"');
    expect(markup).not.toContain("stroke-accent");
    expect(markup).toMatch(/<button[^>]*disabled=""[^>]*>Start</);
    expect(markup).toMatch(/<button[^>]*disabled=""[^>]*>Reference</);
  });

  it("draws the spectrum over velocity with its line window", () => {
    useSpectrometerStore.getState().put({ node: "spec", running: true, spectrum: SPECTRUM });
    const markup = render(SpectrometerFace, RUNNING);
    expect(markup).toContain("stroke-accent");
    expect(markup).toContain("Line window");
    expect(markup).toContain("-100 km/s");
    expect(markup).toContain("+100 km/s");
    expect(markup).toContain("40.0 K");
    expect(markup).toContain("LSR");
    expect(markup).toContain("Stop");
  });

  it("names the loads it holds", () => {
    useSpectrometerStore
      .getState()
      .put({ node: "spec", running: true, spectrum: SPECTRUM, reference: true, hot: true });
    expect(render(SpectrometerFace, RUNNING)).toContain("Reference, Hot");
  });

  it("says when velocities are against the antenna", () => {
    useSpectrometerStore
      .getState()
      .put({ node: "spec", running: true, spectrum: { ...SPECTRUM, lsr: false } });
    expect(render(SpectrometerFace, RUNNING)).toContain("Topocentric");
  });
});

describe("StarTrackerFace", () => {
  it("keeps its dome before it has a target", () => {
    const markup = render(StarTrackerFace, TRACKER);
    expect(markup).toContain('aria-label="Sky view"');
    expect(markup).not.toContain("Where the target is now");
  });

  it("marks a target over the horizon", () => {
    useStarTrackerStore
      .getState()
      .put({ node: "star", name: "Cas A", pointing: POINTING, visible: true });
    expect(render(StarTrackerFace, TRACKER)).toContain("Where the target is now");
  });

  it("leaves a target that has set off the dome", () => {
    useStarTrackerStore.getState().put({
      node: "star",
      name: "Cas A",
      pointing: { ...POINTING, elevation_deg: -12 },
      visible: false,
    });
    expect(render(StarTrackerFace, TRACKER)).not.toContain("Where the target is now");
  });
});

describe("SkyMapFace", () => {
  it("keeps its graticule and holds Clear while it is empty", () => {
    const markup = render(SkyMapFace, MAP);
    expect(markup.match(/<line/g)).toHaveLength(10);
    expect(markup).not.toContain("<rect");
    expect(markup).toContain("180°");
    expect(markup).toMatch(/<button[^>]*disabled=""[^>]*>Clear</);
  });

  it("draws one cell per measured patch of sky", () => {
    useSkyMapStore.getState().put({
      node: "map",
      frame: "equatorial",
      quantity: "integral",
      cell_deg: 5,
      unit: "K km/s",
      readings: 3,
      cells: [
        { longitude_deg: 2.5, latitude_deg: 2.5, value: 40, seconds: 120, readings: 2 },
        { longitude_deg: 92.5, latitude_deg: -32.5, value: 4, seconds: 60, readings: 1 },
      ],
    });
    const markup = render(SkyMapFace, MAP);
    expect(markup.match(/<rect/g)).toHaveLength(2);
    expect(markup).toContain("0.17h +2.5°: 40.00 K km/s, 2 in 120 s");
    expect(markup).toContain("12h");
    expect(markup).not.toMatch(/<button[^>]*disabled=""[^>]*>Clear</);
  });
});
