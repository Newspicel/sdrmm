import { describe, expect, it } from "vitest";
import type { PatchNode } from "../../lib/types";
import { renderFace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { resolvedNodeOf, resolvedPatch } from "../../test/resolved";
import { SignalGenFace } from "./SignalGenFace";

describe("SignalGenFace", () => {
  it("keeps a disabled dial and Start button while stopped", () => {
    const node: PatchNode = placed("gen", {
      kind: "device",
      data: { device: { backend: "virtual", key: "gen-test" }, stopped: true },
    });
    const resolved = resolvedPatch([resolvedNodeOf("gen", "device")]);
    const html = renderFace(SignalGenFace, node, {
      graph: { nodes: [node], edges: [] },
      resolved,
    });
    expect(html).toContain("stopped");
    expect(html).toContain("MHz");
    expect(html).toContain(">Start<");
  });
});
