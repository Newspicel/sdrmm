import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { useFusionStore } from "../../lib/fusion";
import type {
  ChannelStatus,
  DfEstimate,
  DfFusionState,
  DfStation,
  PatchGraph,
  PatchNode,
  PatchNodeOf,
} from "../../lib/types";
import { catalogBody, processorBody } from "../../test/catalog";
import { renderFace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { HeatMarks } from "./FusionHeat";
import { TriangulationFace } from "./TriangulationFace";
import {
  crossesLines,
  fusionSources,
  geoToGrid,
  insideBox,
  stationAge,
  stationAlign,
  stationBearing,
  stationSigma,
} from "./triangulation";

function station(last_seen: string, over: Partial<DfStation> = {}): DfStation {
  return { station_id: "north", lat: 51.5, lon: 7.0, bearings: 3, last_seen, ...over };
}

const TRI: PatchNode = placed("tri", catalogBody("triangulation"));

function wire(from: string, to: string, port = "events") {
  return { from: { node: from, port: "events" }, to: { node: to, port } };
}

const WIRED: PatchGraph = {
  nodes: [
    placed("finder", processorBody("df")),
    placed("walk", catalogBody("hunt")),
    placed("filter", catalogBody("event_filter")),
    placed("east", processorBody("df")),
    TRI,
  ],
  edges: [
    wire("finder", "tri"),
    wire("walk", "tri"),
    wire("east", "filter"),
    wire("filter", "tri"),
  ],
};

const FUSED: DfFusionState = {
  estimate: {
    lat: 51.95012,
    lon: 13.05033,
    ellipse_major_m: 120,
    ellipse_minor_m: 40,
    ellipse_bearing_deg: 30,
    converged: true,
    samples: 7,
  },
  nav: {
    lat: 51.95,
    lon: 13.05,
    kind: "probe",
    revision: 2,
    distance_m: 2_400,
    bearing_deg: 123.4,
  },
  stations: [
    station("2026-01-01T00:09:58Z", {
      station_id: "roof",
      last_bearing_deg: 137.04,
      sigma_deg: 3.1,
    }),
  ],
  samples: 7,
  dropped: 2,
  refused: 0,
};

const FUSED_STATUS: ChannelStatus = {
  readouts: [
    {
      key: "estimate",
      label: "Estimate",
      value: { type: "position", value: { lat: 51.95012, lon: 13.05033 } },
    },
    { key: "spread", label: "Spread", value: { type: "text", value: "120 m × 40 m" } },
    {
      key: "guidance",
      label: "Guidance",
      value: { type: "text", value: "Drive across · 123° · 2.4 km" },
    },
  ],
};

afterEach(() => {
  useFusionStore.setState({ byNode: {}, statusByNode: {} });
});

describe("stationAge", () => {
  const now = Date.parse("2026-01-01T00:10:00Z");

  it("says how long ago a finder last reported", () => {
    expect(stationAge(station("2026-01-01T00:09:58Z"), now)).toBe("just now");
    expect(stationAge(station("2026-01-01T00:09:30Z"), now)).toBe("30s ago");
    expect(stationAge(station("2026-01-01T00:05:00Z"), now)).toBe("5m ago");
  });

  it("does not pretend to know an unreadable time", () => {
    expect(stationAge(station("who knows"), now)).toBe("just now");
  });

  it("shows the last bearing and its sigma, or a dash", () => {
    expect(stationBearing(station("", { last_bearing_deg: 137.04 }))).toBe("137.0°");
    expect(stationBearing(station(""))).toBe("-");
    expect(stationSigma(station("", { sigma_deg: 3.14 }))).toBe("3.1°");
    expect(stationSigma(station("", { sigma_deg: 0 }))).toBe("-");
    expect(stationAlign(station("", { align_deg: 4.83 }))).toBe("+4.8°");
    expect(stationAlign(station("", { align_deg: -2 }))).toBe("-2.0°");
    expect(stationAlign(station(""))).toBe("-");
  });
});

describe("geoToGrid", () => {
  const frame = { south: 51.9, west: 12.9, north: 52.1, east: 13.3 };
  const box = { w: 400, h: 180 };

  it("maps corners of the grid to corners of the box", () => {
    expect(geoToGrid({ lat: 52.1, lon: 12.9 }, frame, box)).toEqual({ x: 0, y: 0 });
    expect(geoToGrid({ lat: 51.9, lon: 13.3 }, frame, box)).toEqual({ x: 400, y: 180 });
    const middle = geoToGrid({ lat: 52.0, lon: 13.1 }, frame, box);
    expect(middle.x).toBeCloseTo(200, 6);
    expect(middle.y).toBeCloseTo(90, 6);
  });

  it("keeps a point outside the grid off the box and survives an empty grid", () => {
    expect(insideBox(geoToGrid({ lat: 52.2, lon: 13.1 }, frame, box), box)).toBe(false);
    const flat = { south: 52, west: 13, north: 52, east: 13 };
    expect(geoToGrid({ lat: 52, lon: 13 }, flat, box)).toEqual({ x: 200, y: 90 });
  });
});

describe("HeatMarks", () => {
  it("draws stations, the estimate and other emitters where the grid puts them", () => {
    const estimate: DfEstimate = {
      lat: 1,
      lon: 2,
      ellipse_major_m: 120,
      ellipse_minor_m: 40,
      ellipse_bearing_deg: 30,
      converged: true,
      samples: 7,
    };
    const html = renderToStaticMarkup(
      createElement(HeatMarks, {
        bounds: { south: 0, west: 0, north: 2, east: 4 },
        box: { w: 400, h: 200 },
        estimate,
        emitters: [estimate, { ...estimate, lat: 0.5, lon: 1 }],
        stations: [
          station("", { station_id: "roof", lat: 2, lon: 0 }),
          station("", { station_id: "far", lat: 10, lon: 2 }),
        ],
      }),
    );
    expect(html).toMatch(/<circle cx="0" cy="0"[^>]*><title>roof<\/title>/);
    expect(html).not.toContain("far");
    expect(html).toContain('d="M194 100H206M200 94V106" class="stroke-accent stroke-2"');
    expect(html).toContain('d="M94 150H106M100 144V156" class="stroke-accent/40"');
    expect(html.match(/<path/g)).toHaveLength(2);
  });
});

function events(sources: { source: string; via?: string[] }[]) {
  return resolvedPort(
    { name: "events", port_type: "events", direction: "in", multi: "many" },
    { feeds: sources.map((feed) => ({ port: "events", ...feed })) },
  );
}

describe("fusionSources", () => {
  it("counts each producer feeding the events input once, through filters", () => {
    const resolved = resolvedPatch([
      resolvedNodeOf("tri", "triangulation", [
        events([{ source: "finder" }, { source: "walk" }, { source: "finder", via: ["filter"] }]),
      ]),
      resolvedNodeOf("log", "decoder_log", [events([{ source: "finder" }])]),
    ]);
    expect(fusionSources(resolved, "tri")).toBe(2);
    expect(fusionSources(resolved, "log")).toBe(1);
    expect(fusionSources(resolved, "nowhere")).toBe(0);
    expect(fusionSources(null, "tri")).toBe(0);
  });
});

describe("TriangulationFace", () => {
  it("holds its shape when nothing is wired", () => {
    const graph = { nodes: [TRI], edges: [] };
    const html = renderFace(TriangulationFace, TRI, { graph });
    expect(html).toContain("0 of 0 reporting");
    expect(html).toContain(">Clear<");
    expect(html).not.toContain("Fade");
    expect(renderFace(TriangulationFace, TRI, { graph, inspected: true })).toContain("Fade");
  });

  it("shows the estimate, guidance, stations and lost bearings", () => {
    useFusionStore.setState({ byNode: { tri: FUSED }, statusByNode: { tri: FUSED_STATUS } });
    const html = renderFace(TriangulationFace, TRI, { graph: WIRED });
    expect(html).toContain("1 of 3 reporting");
    expect(html).toContain("51.95012, 13.05033");
    expect(html).toContain("120 m × 40");
    expect(html).toContain("Drive across · 123°");
    expect(html).toContain("roof");
    expect(html).toContain("137.0°");
    expect(html).toContain("3.1°");
    expect(html).toMatch(/Dropped<b class="font-medium text-warn">/);
    expect(html).not.toContain("Refused");
  });

  it("keeps no grid when it crosses lines", () => {
    const lines = linesNode();
    expect(crossesLines(lines)).toBe(true);
    const graph = { nodes: [lines], edges: [] };
    const html = renderFace(TriangulationFace, lines, { graph, resolved: null });
    expect(html).toContain(">Sources<");
    expect(html).not.toContain("reporting");
    expect(html).not.toContain(">Clear<");
  });
});

function linesNode(): PatchNodeOf<"triangulation"> {
  if (TRI.kind !== "triangulation") {
    throw new Error("not a triangulation");
  }
  expect(crossesLines(TRI)).toBe(false);
  const settings = { ...TRI.data?.settings, method: "lines" };
  return { ...TRI, data: { ...TRI.data, settings } } as PatchNodeOf<"triangulation">;
}
