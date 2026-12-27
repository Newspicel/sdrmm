import { ReactFlowProvider } from "@xyflow/react";
import { describe, expect, it, vi } from "vitest";
import { render, update, waitFor, withQueries } from "../test/dom";
import { stubWorkspace } from "../test/faceHarness";
import { placed } from "../test/fixtures";
import { Canvas } from "./Canvas";
import { WorkspaceProvider } from "./context";
import { InspectorProvider } from "./inspector";

const NOTE = placed("note1", { kind: "note", data: { text: "here" } });

describe("Canvas", () => {
  it("leaves the arrow keys of a selected node to the tuning hotkeys", async () => {
    const edit = vi.fn();
    const workspace = {
      ...stubWorkspace({
        graph: { nodes: [NOTE], edges: [] },
        resolved: null,
        selected: "note1",
      }),
      edit,
    };
    const { container } = await render(
      withQueries(
        <WorkspaceProvider value={workspace}>
          <ReactFlowProvider>
            <InspectorProvider>
              <Canvas />
            </InspectorProvider>
          </ReactFlowProvider>
        </WorkspaceProvider>,
      ),
    );
    const node = () => container.querySelector<HTMLElement>(".react-flow__node");
    await waitFor(() => expect(node()?.classList.contains("selected")).toBe(true));
    const before = node()?.style.transform;

    const press = new KeyboardEvent("keydown", {
      key: "ArrowRight",
      bubbles: true,
      cancelable: true,
    });
    await update(() => node()?.dispatchEvent(press));

    expect(press.defaultPrevented).toBe(false);
    expect(node()?.style.transform).toBe(before);
  });
});
