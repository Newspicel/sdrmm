import { ReactFlowProvider } from "@xyflow/react";
import { useState } from "react";
import { beforeEach, describe, expect, it } from "vitest";
import { useMessageDrafts } from "../../lib/messageDrafts";
import type { EncoderDescriptor, PatchNode } from "../../lib/types";
import { button, click, render, update, waitFor, withQueries } from "../../test/dom";
import { stubWorkspace } from "../../test/faceHarness";
import { fakeServer } from "../../test/fakeServer";
import { WorkspaceProvider } from "../context";
import { InlineInspector, NoInspect } from "../inspector";
import { EncoderFace } from "./EncoderFace";
import { PanelSurface } from "./NodeShell";

const TONE: EncoderDescriptor = {
  type_id: "tone",
  name: "Tone",
  rate_hz: 48_000,
  bandwidth_hz: 12_500,
  input: "message",
  settings: [],
  message: [{ key: "text", label: "Text", control: { type: "text" }, fallback: "" }],
  defaults: {},
};

const NODE = {
  id: "tx",
  kind: "encoder",
  position: { x: 0, y: 0 },
  data: { encoder_type: "tone" },
} as PatchNode;

const SEND = "POST /api/workspaces/active/nodes/tx/actions";

function Scene() {
  const [foot, setFoot] = useState<HTMLElement | null>(null);
  return (
    <ReactFlowProvider>
      <WorkspaceProvider
        value={{
          ...stubWorkspace({
            graph: { nodes: [NODE], edges: [] },
            resolved: null,
            encoderTypes: [TONE],
          }),
          inspected: NODE.id,
        }}
      >
        <InlineInspector>
          <PanelSurface foot={null}>
            <EncoderFace node={NODE} />
          </PanelSurface>
          <PanelSurface foot={foot}>
            <NoInspect>
              <EncoderFace node={NODE} />
            </NoInspect>
          </PanelSurface>
        </InlineInspector>
        <div ref={setFoot} />
      </WorkspaceProvider>
    </ReactFlowProvider>
  );
}

/** Sets the value the way a browser does, past React's own tracking of it. */
function type(field: HTMLInputElement, text: string): void {
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")?.set?.call(field, text);
  field.dispatchEvent(new Event("input", { bubbles: true }));
}

beforeEach(() => useMessageDrafts.getState().reset());

describe("EncoderFace beside its panel copy", () => {
  it("sends the message typed on the other face", async () => {
    const server = fakeServer({ [SEND]: () => ({ result: "sent" }) });
    const { container } = await render(withQueries(<Scene />));
    const field = container.querySelector("input");
    if (field === null) {
      throw new Error("the message has no text field");
    }
    field.focus();
    await update(() => type(field, "hello"));
    await update(() => field.blur());
    await click(button(container, "Send"));
    await waitFor(() => expect(server.calls(SEND)).toBe(1));
    expect(await server.requests(SEND)[0]?.json()).toEqual({
      action: "send",
      with: { message: { text: "hello" } },
    });
  });
});
