import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { ReactFlowProvider } from "@xyflow/react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { RoleContext } from "../lib/role";
import type { PatchNode, UserRole } from "../lib/types";
import { stubWorkspace } from "../test/faceHarness";
import { placed } from "../test/fixtures";
import { WorkspaceProvider } from "./context";
import { Rack } from "./Rack";

const NOTE = placed("note1", { kind: "note", data: { text: "pinned" } });

function render(node: PatchNode = NOTE, role: UserRole = "admin"): string {
  const workspace = {
    ...stubWorkspace({ graph: { nodes: [node], edges: [] }, resolved: null }),
    rack: { slots: [{ node: node.id, x: 0, y: 0, w: 6, h: 4 }] },
  };
  return renderToStaticMarkup(
    <RoleContext value={role}>
      <QueryClientProvider
        client={new QueryClient({ defaultOptions: { queries: { retry: false } } })}
      >
        <ReactFlowProvider>
          <WorkspaceProvider value={workspace}>
            <Rack />
          </WorkspaceProvider>
        </ReactFlowProvider>
      </QueryClientProvider>
    </RoleContext>,
  );
}

describe("Rack grips", () => {
  it("names every grip so a keyboard can reach it", () => {
    const html = render();
    for (const label of [
      "Move Note",
      "Resize Note",
      "Boundary above Note",
      "Boundary below Note",
      "Boundary left of Note",
      "Boundary right of Note",
    ]) {
      expect(html).toContain(`aria-label="${label}"`);
    }
  });

  it("names a grip by the label the operator gave its node", () => {
    expect(render({ ...NOTE, label: "Tower log" })).toContain('aria-label="Move Tower log"');
  });

  it("offers a viewer no grip to move or resize a face", () => {
    const html = render(NOTE, "viewer");
    expect(html).not.toContain('aria-label="Move');
    expect(html).not.toContain("_header]:cursor-grab");
  });

  it("hides no grip from assistive tech and offers the arrow keys", () => {
    const html = render();
    expect(html).not.toContain('aria-hidden="true" title="Resize"');
    expect(html).toContain('aria-keyshortcuts="ArrowUp ArrowDown ArrowLeft ArrowRight"');
  });

  it("stretches the face over its slot and lets a narrow slot scroll", () => {
    const html = render();
    expect(html).not.toMatch(/style="width:/);
    expect(html).toMatch(
      /class="size-full overflow-auto"><div class="h-full" style="min-width:[\d.]+rem"/,
    );
  });
});
