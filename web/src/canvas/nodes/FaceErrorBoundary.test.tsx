import { ReactFlowProvider } from "@xyflow/react";
import { Suspense } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { catalogBody } from "../../test/catalog";
import { stubWorkspace } from "../../test/faceHarness";
import { placed } from "../../test/fixtures";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { WorkspaceProvider } from "../context";
import { FaceErrorBoundary } from "./FaceErrorBoundary";
import { retryingLazy } from "./index";
import { CanvasSurface } from "./NodeShell";

const settle = () => new Promise((resolve) => setTimeout(resolve, 0));
const Healthy = () => <span>loaded face</span>;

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

  it("fetches a face's code again on retry after its load failed", async () => {
    const node = placed("scope1", catalogBody("scope"));
    let calls = 0;
    const slot = retryingLazy(() => {
      calls += 1;
      return calls === 1 ? Promise.reject(new Error("chunk failed")) : Promise.resolve(Healthy);
    });
    const draw = () => {
      const Face = slot();
      return renderToStaticMarkup(
        <Suspense fallback={null}>
          <Face node={node} />
        </Suspense>,
      );
    };
    const failed = slot();
    draw();
    await settle();
    expect(slot()).not.toBe(failed);
    draw();
    await settle();
    expect(draw()).toContain("loaded face");
    expect(calls).toBe(2);
  });
});
