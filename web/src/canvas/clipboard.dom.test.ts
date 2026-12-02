import { beforeEach, describe, expect, it, vi } from "vitest";
import type { PatchGraph, WorkspaceSnapshot } from "../lib/types";
import { renderHook } from "../test/dom";
import { placed } from "../test/fixtures";
import { PASTE_OFFSET_PX, useClipboard } from "./clipboard";
import type { Workspace } from "./context";

interface Props {
  selection: readonly string[];
  canEdit: boolean;
}

const GRAPH: PatchGraph = {
  nodes: [placed("scope1", { kind: "scope" }), placed("dev", { kind: "device", data: {} })],
  edges: [],
};

function bench(initial: Props) {
  const edits: ((snapshot: WorkspaceSnapshot) => WorkspaceSnapshot)[] = [];
  const workspace = {
    graph: GRAPH,
    edit: vi.fn((edit: (snapshot: WorkspaceSnapshot) => WorkspaceSnapshot) => edits.push(edit)),
    apply: vi.fn(),
    select: vi.fn(),
  };
  const pasted = vi.fn<(ids: readonly string[]) => void>();
  const graphAfter = (edit: number): PatchGraph | undefined =>
    edits[edit]?.({ graph: GRAPH } as WorkspaceSnapshot).graph;
  return renderHook(
    ({ selection, canEdit }: Props) =>
      useClipboard(workspace as unknown as Workspace, selection, pasted, canEdit),
    initial,
  ).then((hook) => ({ hook, workspace, pasted, graphAfter }));
}

/** The system clipboard, shared by every window like the real one. */
let system = "";

function fire(type: "copy" | "paste", target: EventTarget = document.body): ClipboardEvent {
  const clipboardData = new DataTransfer();
  clipboardData.setData("text/plain", system);
  const event = new ClipboardEvent(type, { clipboardData, bubbles: true, cancelable: true });
  target.dispatchEvent(event);
  system = clipboardData.getData("text/plain");
  return event;
}

const copy = (target?: EventTarget) => fire("copy", target);
const paste = (target?: EventTarget) => fire("paste", target);

describe("useClipboard", () => {
  beforeEach(() => {
    system = "";
  });

  it("leaves paste to the browser for text that is not nodes", async () => {
    const { workspace } = await bench({ selection: ["scope1"], canEdit: true });
    system = "hello";
    expect(paste().defaultPrevented).toBe(false);
    expect(workspace.edit).not.toHaveBeenCalled();
  });

  it("leaves copy to the browser with no node selected", async () => {
    await bench({ selection: [], canEdit: true });
    expect(copy().defaultPrevented).toBe(false);
  });

  it("pastes a copy beside the original, each paste a step further", async () => {
    const { workspace, pasted, graphAfter } = await bench({ selection: ["scope1"], canEdit: true });
    expect(copy().defaultPrevented).toBe(true);
    expect(paste().defaultPrevented).toBe(true);
    paste();
    const ids = pasted.mock.calls.map(([made]) => made[0]);
    expect(new Set([...ids, "scope1", "dev"]).size).toBe(4);
    expect(graphAfter(0)?.nodes.at(-1)).toMatchObject({
      id: ids[0],
      kind: "scope",
      position: { x: PASTE_OFFSET_PX, y: PASTE_OFFSET_PX },
    });
    expect(graphAfter(1)?.nodes.at(-1)?.position.x).toBe(2 * PASTE_OFFSET_PX);
    expect(vi.mocked(workspace.select).mock.calls).toEqual(ids.map((id) => [id]));
    expect(workspace.apply).not.toHaveBeenCalled();
  });

  it("copies the selection of the latest render and runs a pasted radio", async () => {
    const { hook, workspace, graphAfter } = await bench({ selection: ["scope1"], canEdit: true });
    await hook.rerender({ selection: ["dev"], canEdit: true });
    copy();
    paste();
    expect(graphAfter(0)?.nodes.at(-1)?.kind).toBe("device");
    expect(workspace.apply).toHaveBeenCalledOnce();
  });

  it("pastes what another workspace copied", async () => {
    const source = await bench({ selection: ["scope1"], canEdit: true });
    copy();
    await source.hook.unmount();
    const { pasted, graphAfter } = await bench({ selection: [], canEdit: true });
    expect(paste().defaultPrevented).toBe(true);
    expect(pasted).toHaveBeenCalledOnce();
    expect(graphAfter(0)?.nodes.at(-1)?.kind).toBe("scope");
  });

  it("lets a viewer copy but not paste", async () => {
    const { workspace } = await bench({ selection: ["scope1"], canEdit: false });
    expect(copy().defaultPrevented).toBe(true);
    expect(paste().defaultPrevented).toBe(false);
    expect(workspace.edit).not.toHaveBeenCalled();
  });

  it("leaves a chord typed in a field to the browser", async () => {
    const { workspace } = await bench({ selection: ["scope1"], canEdit: true });
    const field = document.body.appendChild(document.createElement("input"));
    expect(paste(field).defaultPrevented).toBe(false);
    field.remove();
    expect(workspace.edit).not.toHaveBeenCalled();
  });

  it("stops listening once unmounted", async () => {
    const { hook, workspace } = await bench({ selection: ["scope1"], canEdit: true });
    await hook.unmount();
    expect(paste().defaultPrevented).toBe(false);
    expect(workspace.edit).not.toHaveBeenCalled();
  });
});
