import { useEffect, useLayoutEffect, useRef } from "react";
import { MAX_EDGES, MAX_NODES } from "../lib/limits";
import { pushToast } from "../lib/toasts";
import type { PatchEdge, PatchGraph, PatchNode, Position } from "../lib/types";
import type { Workspace } from "./context";
import { newNodeId, nodeIds, opensDevice } from "./graph";
import { type Chord, isTyping } from "./useHotkeys";

export interface Clipboard {
  nodes: readonly PatchNode[];
  edges: readonly PatchEdge[];
}

export const PASTE_OFFSET_PX = 32;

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

/** What a chord asks of the clipboard. A viewer may copy, but never paste. */
export function clipboardAction(event: Chord, canEdit: boolean): "copy" | "paste" | null {
  if (!(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey) {
    return null;
  }
  switch (event.key.toLowerCase()) {
    case "c":
      return "copy";
    case "v":
      return canEdit ? "paste" : null;
    default:
      return null;
  }
}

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
  const pastes = useRef(0);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const { workspace: active, selection: selected, onPasted: pasted } = latest.current;
      const action = clipboardAction(event, latest.current.canEdit);
      if (action === null || isTyping(event.target)) {
        return;
      }
      if (action === "copy") {
        if (hasTextSelection()) {
          return;
        }
        const copied = copyNodes(active.graph, selected);
        if (copied === null) {
          return;
        }
        clipboard = copied;
        pastes.current = 0;
        pushToast(
          copied.nodes.length === 1 ? "Copied 1 node" : `Copied ${copied.nodes.length} nodes`,
          "info",
        );
        event.preventDefault();
        return;
      }
      const held = clipboard;
      if (held === null) {
        return;
      }
      event.preventDefault();
      const refusal = pasteRefusal(active.graph, held);
      if (refusal !== null) {
        pushToast(refusal);
        return;
      }
      pastes.current += 1;
      const step = PASTE_OFFSET_PX * pastes.current;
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
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, []);
}

let clipboard: Clipboard | null = null;

function hasTextSelection(): boolean {
  const selection = window.getSelection();
  return selection !== null && !selection.isCollapsed && selection.toString() !== "";
}
