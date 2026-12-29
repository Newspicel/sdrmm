import { afterEach, describe, expect, it } from "vitest";
import { useSpectrumMonitorStore } from "../../lib/atlas";
import type { PatchNode } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { bandLabel, SpectrumMonitorFace } from "./SpectrumMonitorFace";

function render(data: { start_hz?: number; stop_hz?: number }, inspected = true): string {
  const node: PatchNode = placed("monitor", { kind: "spectrum_monitor", data });
  return renderFace(SpectrumMonitorFace, node, { graph: { nodes: [node], edges: [] }, inspected });
}

afterEach(() => {
  useSpectrumMonitorStore.getState().reset();
});

describe("SpectrumMonitorFace", () => {
  it("sets how it sweeps in the inspector", () => {
    const html = render({});
    expect(html).toContain("Dwell");
    expect(html).toContain('value="1000"');
    expect(html).toContain("Firmware");
  });

  it("shows where its sweep is", () => {
    useSpectrumMonitorStore.getState().put({
      node: "monitor",
      how: "stepping",
      round: 12,
      at_hz: 145_500_000,
      readouts: [
        { key: "round", label: "Round", value: { type: "text", value: "12" } },
        { key: "how", label: "Sweep", value: { type: "text", value: "stepping" } },
      ],
    });
    const html = render({}, false);
    expect(html).toContain("Round");
    expect(html).toContain("stepping");
  });

  it("shows all until a range is set", () => {
    const html = render({});
    expect(html.match(/placeholder="all"[^>]*value=""/g)).toHaveLength(2);
  });

  it("shows the range in MHz", () => {
    const html = render({ start_hz: 446e6, stop_hz: 446.2e6 });
    expect(html).toContain('value="446"');
    expect(html).toContain('value="446.2"');
  });

  it("keeps its settings off the face", () => {
    expect(render({}, false)).not.toContain("Lowest frequency");
  });

  it("reads its settings on the face", () => {
    const html = render({ start_hz: 446e6, stop_hz: 446.2e6 }, false);
    expect(html).toContain("Band");
    expect(html).toContain("446–446.2");
    expect(html).toContain("Protocols");
  });
});

describe("bandLabel", () => {
  it("reads open edges", () => {
    expect(bandLabel(null, null)).toBe("All");
    expect(bandLabel(446, null)).toBe("446–… MHz");
    expect(bandLabel(null, 450)).toBe("…–450 MHz");
  });
});
