import { ReactFlowProvider } from "@xyflow/react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { catalogBody } from "../../test/catalog";
import { stubWorkspace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { WorkspaceProvider } from "../context";
import { FaceErrorBoundary } from "./FaceErrorBoundary";
import { CanvasSurface } from "./NodeShell";

describe("FaceErrorBoundary", () => {
  it("renders children untouched when healthy", () => {
    const node = placed("scope1", catalogBody("scope"));
    const html = renderToStaticMarkup(
      <FaceErrorBoundary node={node}>
        <span>healthy face</span>
      </FaceErrorBoundary>,
    );
    expect(html).toContain("healthy face");
  });

  it("renders a fault inside NodeShell and keeps the node's ports mounted", () => {
    const node = placed("scope1", catalogBody("scope"));
    const resolved = resolvedPatch([
      resolvedNodeOf("scope1", "scope", [
        resolvedPort({ name: "iq", port_type: "iq", direction: "in" }),
      ]),
    ]);
    const boundary = new FaceErrorBoundary({ node, children: <span>hidden</span> });
    boundary.state = FaceErrorBoundary.getDerivedStateFromError(new Error("boom"));
    const html = renderToStaticMarkup(
      <ReactFlowProvider>
        <WorkspaceProvider value={stubWorkspace({ graph: { nodes: [node], edges: [] }, resolved })}>
          <CanvasSurface>{boundary.render()}</CanvasSurface>
        </WorkspaceProvider>
      </ReactFlowProvider>,
    );
    expect(html).toContain('role="alert"');
    expect(html).toContain("Face failed to draw");
    expect(html).toContain(">Retry<");
    expect(html).toContain('data-handleid="iq"');
  });
});
