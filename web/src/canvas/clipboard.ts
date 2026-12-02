import { useEffect, useLayoutEffect, useRef } from "react";
import { MAX_EDGES, MAX_NODES } from "../lib/limits";
import { isRecord } from "../lib/remembered";
import { pushToast } from "../lib/toasts";
import type { PatchEdge, PatchGraph, PatchNode, Position } from "../lib/types";
import type { Workspace } from "./context";
import { newNodeId, nodeIds, opensDevice } from "./graph";
import { isTyping } from "./useHotkeys";

export interface Clipboard {
  nodes: readonly PatchNode[];
  edges: readonly PatchEdge[];
}

export const PASTE_OFFSET_PX = 32;

/** Tags copied nodes on the system clipboard, so another window or workspace can paste them. */
export const CLIPBOARD_FORMAT = "sdrmm.nodes";

export function clipboardText(clipboard: Clipboard): string {
  return JSON.stringify({
    format: CLIPBOARD_FORMAT,
    nodes: clipboard.nodes,
    edges: clipboard.edges,
  });
}

/** Nodes copied from any window, or null for text that is not ours. */
export function parseClipboard(text: string): Clipboard | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || parsed.format !== CLIPBOARD_FORMAT) {
    return null;
  }
  const { nodes, edges } = parsed;
  if (!Array.isArray(nodes) || !nodes.every(isNode) || !Array.isArray(edges)) {
    return null;
  }
  const ids = new Set(nodes.map((node) => node.id));
  if (ids.size !== nodes.length || !edges.every((edge) => isEdgeAmong(edge, ids))) {
    return null;
  }
  return { nodes, edges };
}

function isNode(value: unknown): value is PatchNode {
  return (
    isRecord(value) &&
    typeof value.id === "string" &&
    typeof value.kind === "string" &&
    isRecord(value.position) &&
    Number.isFinite(value.position.x) &&
    Number.isFinite(value.position.y)
  );
}

function isEdgeAmong(value: unknown, ids: ReadonlySet<string>): value is PatchEdge {
  return isRecord(value) && isEndAmong(value.from, ids) && isEndAmong(value.to, ids);
}

function isEndAmong(value: unknown, ids: ReadonlySet<string>): boolean {
  return (
    isRecord(value) &&
    typeof value.port === "string" &&
    typeof value.node === "string" &&
    ids.has(value.node)
  );
}

export function copyNodes(graph: PatchGraph, ids: readonly string[]): Clipboard | null {
  const wanted = new Set(ids);
  const nodes = graph.nodes.filter((node) => wanted.has(node.id));
  if (nodes.length === 0) {
    return null;
  }
  const inside = new Set(nodes.map((node) => node.id));
  const edges = (graph.edges ?? []).filter(
    (edge) => inside.has(edge.from.node) && inside.has(edge.to.node),
  );
  return { nodes, edges };
}

export function pasteRefusal(graph: PatchGraph, clipboard: Clipboard): string | null {
  if (graph.nodes.length + clipboard.nodes.length > MAX_NODES) {
    return `a patch holds ${MAX_NODES} nodes`;
  }
  if ((graph.edges ?? []).length + clipboard.edges.length > MAX_EDGES) {
    return `a patch holds ${MAX_EDGES} wires`;
  }
  return null;
}

export function pasteRuns(clipboard: Clipboard): boolean {
  return clipboard.edges.length > 0 || clipboard.nodes.some((node) => opensDevice(node.kind));
}

export function pasteIds(graph: PatchGraph, clipboard: Clipboard): string[] {
  const taken = nodeIds(graph);
  return clipboard.nodes.map((node) => {
    const id = newNodeId(node.kind, taken);
    taken.add(id);
    return id;
  });
}

export function pasteNodes(
  graph: PatchGraph,
  clipboard: Clipboard,
  offset: Position,
  ids: readonly string[],
): PatchGraph {
  const taken = nodeIds(graph);
  const minted = new Map(
    clipboard.nodes.map((node, index) => {
      const id = ids[index] ?? newNodeId(node.kind, taken);
      taken.add(id);
      return [node.id, id] as const;
    }),
  );
  const rename = (node: string): string => minted.get(node) ?? node;
  return {
    nodes: [
      ...graph.nodes,
      ...clipboard.nodes.map((node) => copyOf(node, rename(node.id), offset)),
    ],
    edges: [
      ...(graph.edges ?? []),
      ...clipboard.edges.map((edge) => ({
        from: { node: rename(edge.from.node), port: edge.from.port },
        to: { node: rename(edge.to.node), port: edge.to.port },
      })),
    ],
  };
}

function copyOf(node: PatchNode, id: string, offset: Position): PatchNode {
  const position = { x: node.position.x + offset.x, y: node.position.y + offset.y };
  if (opensDevice(node.kind)) {
    return { ...node, id, position, data: {} } as PatchNode;
  }
  return { ...node, id, position };
}

/** Copy and paste ride the system clipboard: a viewer may copy, but never paste. */
export function useClipboard(
  workspace: Workspace,
  selection: readonly string[],
  onPasted: (ids: readonly string[]) => void,
  canEdit: boolean,
): void {
  const latest = useRef({ workspace, selection, onPasted, canEdit });
  useLayoutEffect(() => {
    latest.current = { workspace, selection, onPasted, canEdit };
  });
  const repeat = useRef({ text: "", pastes: 0 });

  useEffect(() => {
    const onCopy = (event: ClipboardEvent) => {
      const { workspace: active, selection: selected } = latest.current;
      if (event.clipboardData === null || isTyping(event.target) || hasTextSelection()) {
        return;
      }
      const copied = copyNodes(active.graph, selected);
      if (copied === null) {
        return;
      }
      const text = clipboardText(copied);
      event.clipboardData.setData("text/plain", text);
      event.preventDefault();
      repeat.current = { text, pastes: 0 };
      pushToast(
        copied.nodes.length === 1 ? "Copied 1 node" : `Copied ${copied.nodes.length} nodes`,
        "info",
      );
    };
    const onPaste = (event: ClipboardEvent) => {
      const { workspace: active, onPasted: pasted, canEdit: editable } = latest.current;
      if (!editable || isTyping(event.target)) {
        return;
      }
      const text = event.clipboardData?.getData("text/plain") ?? "";
      const held = parseClipboard(text);
      if (held === null) {
        return;
      }
      event.preventDefault();
      const refusal = pasteRefusal(active.graph, held);
      if (refusal !== null) {
        pushToast(refusal);
        return;
      }
      const pastes = repeat.current.text === text ? repeat.current.pastes + 1 : 1;
      repeat.current = { text, pastes };
      const step = PASTE_OFFSET_PX * pastes;
      const ids = pasteIds(active.graph, held);
      active.edit((snapshot) => ({
        ...snapshot,
        graph: pasteNodes(snapshot.graph, held, { x: step, y: step }, ids),
      }));
      if (pasteRuns(held)) {
        active.apply();
      }
      pasted(ids);
      active.select(ids[0] ?? null);
    };
    document.addEventListener("copy", onCopy);
    document.addEventListener("paste", onPaste);
    return () => {
      document.removeEventListener("copy", onCopy);
      document.removeEventListener("paste", onPaste);
    };
  }, []);
}

function hasTextSelection(): boolean {
  const selection = window.getSelection();
  return selection !== null && !selection.isCollapsed && selection.toString() !== "";
}
