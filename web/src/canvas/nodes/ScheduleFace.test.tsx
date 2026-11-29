import { afterEach, describe, expect, it } from "vitest";
import { useScheduleStore } from "../../lib/schedule";
import type { PatchNode } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { ScheduleFace } from "./ScheduleFace";

afterEach(() => useScheduleStore.setState({ byNode: {} }));

describe("ScheduleFace", () => {
  it("shows Windows and Zone readouts on an empty schedule", () => {
    const node: PatchNode = placed("clock", { kind: "schedule", data: {} });
    const resolved = resolvedPatch([resolvedNodeOf("clock", "schedule")]);
    const html = renderFace(ScheduleFace, node, { graph: { nodes: [node], edges: [] }, resolved });
    expect(html).toContain(">Windows<");
    expect(html).toContain(">0<");
    expect(html).toContain(">Zone<");
    expect(html).toContain(">Server<");
  });

  it("shows the configured zone and reports a server fault once wired", () => {
    const node: PatchNode = placed("clock", {
      kind: "schedule",
      data: { windows: [{ start_min: 480, stop_min: 540, days: [] }], zone: "Europe/Berlin" },
    });
    useScheduleStore.setState({
      byNode: { clock: { node: "clock", on: false, error: "bad zone" } },
    });
    const resolved = resolvedPatch([
      resolvedNodeOf("clock", "schedule", [
        resolvedPort(
          { name: "control", port_type: "control", direction: "out" },
          { reaches: [{ sink: "radio", port: "control", kinds: [] }] },
        ),
      ]),
    ]);
    const html = renderFace(ScheduleFace, node, { graph: { nodes: [node], edges: [] }, resolved });
    expect(html).toContain(">1<");
    expect(html).toContain(">Europe/Berlin<");
    expect(html).toContain('role="alert"');
    expect(html).toContain("bad zone");
  });
});
