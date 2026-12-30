import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Capture } from "../../lib/microphoneCapture";
import { RoleContext } from "../../lib/role";
import type { PatchNode, SendMode } from "../../lib/types";
import { SdrSocket } from "../../lib/ws";
import { button, render, update, withQueries } from "../../test/dom";
import { stubWorkspace } from "../../test/faceHarness";
import { resolvedNodeOf, resolvedPatch, resolvedPort } from "../../test/resolved";
import { type Workspace, WorkspaceProvider } from "../context";
import { NoInspect } from "../inspector";
import { MicrophoneFace } from "./MicrophoneFace";
import { MicrophoneOwners } from "./MicrophoneOwners";
import { microphoneOf } from "./microphones";
import { PanelSurface } from "./NodeShell";

type OnFrame = (frame: Float32Array, peak: number) => void;

const startCapture = vi.hoisted(() => vi.fn<(onFrame: OnFrame) => Promise<Capture>>());
vi.mock("../../lib/microphoneCapture", () => ({ startCapture }));

const stop = vi.fn<() => void>();

const RESOLVED = resolvedPatch([
  resolvedNodeOf("mic", "microphone", [
    resolvedPort(
      { name: "audio", port_type: "audio", direction: "out" },
      { reaches: [{ port: "audio", sink: "out" }] },
    ),
  ]),
]);

function microphone(send: SendMode): PatchNode {
  return {
    id: "mic",
    kind: "microphone",
    position: { x: 0, y: 0 },
    data: { send, threshold_db: -35, hang_ms: 600 },
  };
}

function workspace(send: SendMode, over: Partial<Workspace> = {}): Workspace {
  const graph = { nodes: [microphone(send)], edges: [] };
  return { ...stubWorkspace({ graph, resolved: RESOLVED }), ...over };
}

function scene(value: Workspace, faces: ReactNode): ReactNode {
  return withQueries(
    <WorkspaceProvider value={value}>
      <MicrophoneOwners />
      {faces}
    </WorkspaceProvider>,
  );
}

function face(send: SendMode): ReactNode {
  return (
    <PanelSurface foot={null}>
      <NoInspect>
        <MicrophoneFace node={microphone(send)} />
      </NoInspect>
    </PanelSurface>
  );
}

function twoFaces(send: SendMode): ReactNode {
  return (
    <>
      <section aria-label="canvas">{face(send)}</section>
      <section aria-label="panel">{face(send)}</section>
    </>
  );
}

function talk(container: HTMLElement, place: string): HTMLButtonElement {
  const section = container.querySelector<HTMLElement>(`[aria-label="${place}"]`);
  if (section === null) {
    throw new Error(`no ${place}`);
  }
  return button(section, "Talk");
}

const pointer = (type: string, init: MouseEventInit = {}) =>
  new MouseEvent(type, { bubbles: true, ...init });
const space = (type: string) => new KeyboardEvent(type, { key: " ", bubbles: true });

beforeEach(() => {
  stop.mockReset();
  startCapture.mockReset();
  startCapture.mockResolvedValue({ stop });
});

describe("MicrophoneOwners", () => {
  it("captures and sends once however many faces show the microphone", async () => {
    const socket = new SdrSocket();
    const send = vi.spyOn(socket, "send");
    const { rerender } = await render(
      scene(workspace("push_to_talk", { socket }), twoFaces("push_to_talk")),
    );
    await rerender(
      scene(workspace("push_to_talk", { socket, talking: true }), twoFaces("push_to_talk")),
    );
    expect(startCapture).toHaveBeenCalledOnce();
    startCapture.mock.calls[0]?.[0](new Float32Array(960), 0.5);
    expect(send).toHaveBeenCalledOnce();
  });

  it("shows one key press on every face", async () => {
    const { container } = await render(scene(workspace("push_to_talk"), twoFaces("push_to_talk")));
    await update(() => talk(container, "canvas").dispatchEvent(pointer("pointerdown")));
    expect(talk(container, "panel").getAttribute("aria-pressed")).toBe("true");
    await update(() => talk(container, "canvas").dispatchEvent(pointer("pointerup")));
    expect(talk(container, "panel").getAttribute("aria-pressed")).toBe("false");
    expect(stop).not.toHaveBeenCalled();
  });

  it("keeps sending while no face is on screen", async () => {
    const value = workspace("continuous");
    const { rerender } = await render(scene(value, face("continuous")));
    await rerender(scene(value, null));
    expect(startCapture).toHaveBeenCalledOnce();
    expect(stop).not.toHaveBeenCalled();
  });

  it("lets go when the talk button loses focus or leaves with the key down", async () => {
    const value = workspace("push_to_talk");
    const { container, rerender } = await render(scene(value, face("push_to_talk")));
    const key = button(container, "Talk");
    key.focus();
    await update(() => key.dispatchEvent(space("keydown")));
    expect(key.getAttribute("aria-pressed")).toBe("true");
    await update(() => key.blur());
    expect(key.getAttribute("aria-pressed")).toBe("false");

    await update(() => key.dispatchEvent(space("keydown")));
    expect(microphoneOf("mic").keyed).toBe(true);
    await rerender(scene(value, null));
    expect(microphoneOf("mic").keyed).toBe(false);
  });

  it("holds a latched key through a blur and lets go on the next press", async () => {
    const { container } = await render(scene(workspace("push_to_talk"), face("push_to_talk")));
    const key = button(container, "Talk");
    key.focus();
    await update(() => key.dispatchEvent(pointer("pointerdown", { shiftKey: true })));
    await update(() => key.dispatchEvent(pointer("pointerup")));
    await update(() => key.blur());
    expect(key.textContent).toBe("Latched");
    await update(() => key.dispatchEvent(pointer("pointerdown")));
    expect(key.textContent).toBe("Talk");
  });

  it("opens no microphone for a viewer, whose audio the server refuses", async () => {
    await render(
      <RoleContext value="viewer">
        {scene(workspace("continuous"), face("continuous"))}
      </RoleContext>,
    );
    expect(startCapture).not.toHaveBeenCalled();
  });
});
