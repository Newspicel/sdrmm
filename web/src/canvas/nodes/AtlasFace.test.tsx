import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it } from "vitest";
import { FULL_VIEW } from "../../components/spectrumView";
import { useAtlasStore } from "../../lib/atlas";
import type { AtlasPanorama, Emitter, PatchNode } from "../../lib/types";
import { catalogBody } from "../../test/catalog";
import { renderFace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { AtlasFace, AtlasMap } from "./AtlasFace";

const ATLAS: PatchNode = placed("atlas", catalogBody("atlas"));
const VIEW = { startHz: 144e6, stopHz: 146e6 };

const PANORAMA: AtlasPanorama = {
  first_hz: 144e6,
  step_hz: 500_000,
  latest: [-90, -40, null, -88],
  hold: [-88, -35, null, -80],
  occupancy: [0, 1, null, 0],
};

const EMITTERS: Emitter[] = [
  {
    id: 4,
    frequency_hz: 144.8e6,
    bandwidth_hz: 12_500,
    modulation: "fm",
    label: "APRS",
    protocol: "APRS",
    confirmed: true,
    snr_db: 24,
    first_seen: "2026-12-29T10:00:00Z",
    last_seen: "2026-12-29T11:00:00Z",
    rounds_seen: 9,
    rounds_looked: 9,
    known: false,
    state: "new",
  },
  {
    id: 5,
    frequency_hz: 145.6e6,
    bandwidth_hz: 12_500,
    modulation: "fm",
    label: "FM",
    snr_db: 12,
    first_seen: "2026-12-29T10:00:00Z",
    last_seen: "2026-12-29T10:30:00Z",
    rounds_seen: 4,
    rounds_looked: 30,
    known: true,
    state: "gone",
  },
];

function render(node: PatchNode): string {
  return renderFace(AtlasFace, node, {
    graph: { nodes: [node], edges: [] },
    resolved: null,
    inspected: true,
  });
}

function map(over: Partial<Parameters<typeof AtlasMap>[0]> = {}): string {
  return renderToStaticMarkup(
    <AtlasMap
      band={VIEW}
      shown={FULL_VIEW}
      onShown={() => {}}
      panorama={PANORAMA}
      emitters={EMITTERS}
      plan={null}
      picked={null}
      onPick={() => {}}
      {...over}
    />,
  );
}

afterEach(() => {
  useAtlasStore.getState().reset();
});

describe("AtlasFace", () => {
  it("keeps its shape before anything is swept", () => {
    const markup = render(ATLAS);
    expect(markup).toContain('aria-label="Band by frequency"');
    for (const label of ["Signal", "Frequency", "Width", "SNR", "State", "Seen", "Mode"]) {
      expect(markup, label).toContain(label);
    }
    expect(markup).toMatch(/<button[^>]*disabled=""[^>]*>Know</);
    expect(markup).toMatch(/<button[^>]*disabled=""[^>]*>Clear</);
    expect(markup).not.toContain('role="alert"');
  });

  it("shows what the atlas counts and offers to clear it", () => {
    useAtlasStore.getState().put({
      node: "atlas",
      mode: "watch",
      phase: "watching",
      round: 12,
      revision: 3,
      sweeps: 40,
      emitters: 2,
      fresh: 1,
      gone: 1,
      start_hz: 144e6,
      stop_hz: 146e6,
      readouts: [
        { key: "phase", label: "State", value: { type: "text", value: "watching" } },
        { key: "fresh", label: "New", value: { type: "text", value: "1" } },
      ],
    });
    const markup = render(ATLAS);
    expect(markup).toContain("watching");
    expect(markup).toContain(">145.0<");
    expect(markup).not.toMatch(/<button[^>]*disabled=""[^>]*>Clear</);
    expect(markup).not.toContain("reset");
  });

  it("holds a fault back while its port is empty", () => {
    useAtlasStore.getState().put({
      node: "atlas",
      mode: "learn",
      phase: "learning",
      round: 1,
      revision: 1,
      sweeps: 1,
      emitters: 0,
      fresh: 0,
      gone: 0,
      error: "holds 5000 signals, more are left out",
    });
    expect(render(ATLAS)).not.toContain("5000 signals");
  });
});

describe("AtlasMap", () => {
  it("draws both traces, the busy bins and every signal by its state", () => {
    const markup = map();
    expect(markup).toContain("stroke-accent");
    expect(markup).toContain("Peak of every round");
    expect(markup).toContain("Busy in 100 % of rounds");
    expect(markup).toContain("APRS · 144.8 MHz · new");
    expect(markup).toContain("fill-warn");
    expect(markup).toContain('stroke-dasharray="4 3"');
    expect(markup).toContain(">144.5<");
  });

  it("thickens the signal picked", () => {
    expect(map({ picked: 4 })).toContain('stroke-width="2"');
    expect(map()).not.toContain('stroke-width="2"');
  });

  it("offers the whole band back once it is closed in", () => {
    const markup = map({ shown: { start: 0.25, end: 0.75 } });
    expect(markup).toContain("2.0× · reset");
    expect(markup).toContain(">144.6<");
    expect(map()).not.toContain("reset");
  });

  it("stays empty without a band", () => {
    const markup = map({ band: null, panorama: null });
    expect(markup).toContain('aria-label="Band by frequency"');
    expect(markup).not.toContain("<path");
    expect(markup).not.toContain("<rect");
    expect(markup).not.toContain("<line");
  });
});
