import {
  type Connection,
  type Edge,
  type EdgeChange,
  type FinalConnectionState,
  type IsValidConnection,
  type Node,
  type NodeChange,
  type OnConnectStart,
} from "@xyflow/react";
import { useCallback } from "react";
import { wiringVerdicts } from "../lib/api";
import { pushToast, toastError } from "../lib/toasts";
import type { PatchEdge, PatchGraph, PortRef } from "../lib/types";
import { useWiringStore, wireRefusal } from "../lib/wiring";
import type { FlowData } from "./Canvas";
import type { Workspace } from "./context";
import { addEdge, type GraphContext, portOf, removeEdge } from "./graph";
import { dropNodes } from "./remove";

export function useGraphChanges(
  workspace: Workspace,
  onNodesChange: (changes: NodeChange<Node<FlowData>>[]) => void,
  onEdgesChange: (changes: EdgeChange<Edge>[]) => void,
  commitGeometry: (ids: readonly string[]) => void,
) {
  const handleNodesChange = useCallback(
    (changes: NodeChange<Node<FlowData>>[]) => {
      onNodesChange(changes);
      const selects = changes.filter((change) => change.type === "select");
      if (selects.length > 0) {
        workspace.select(selects.find((change) => change.selected)?.id ?? null);
      }
      const removed: string[] = [];
      const resized: string[] = [];
      for (const change of changes) {
        if (change.type === "dimensions" && change.resizing === false) {
          resized.push(change.id);
        }
        if (change.type === "remove") {
          removed.push(change.id);
        }
      }
      if (resized.length > 0) {
        queueMicrotask(() => commitGeometry(resized));
      }
      dropNodes(workspace, removed);
    },
    [onNodesChange, workspace, commitGeometry],
  );

  const handleEdgesChange = useCallback(
    (changes: EdgeChange<Edge>[]) => {
      onEdgesChange(changes);
      let cut = false;
      for (const change of changes) {
        if (change.type === "remove") {
          workspace.edit((snapshot) => ({
            ...snapshot,
            graph: removeEdge(snapshot.graph, change.id),
          }));
          cut = true;
        }
      }
      if (cut) {
        workspace.apply();
      }
    },
    [onEdgesChange, workspace],
  );

  return { handleNodesChange, handleEdgesChange };
}

export function refusalOf(
  context: GraphContext,
  graph: PatchGraph,
  from: PortRef,
  to: PortRef,
): string | null {
  return wireRefusal(useWiringStore.getState().verdicts, {
    from,
    to,
    out: portOf(context, graph, from, "out"),
    input: portOf(context, graph, to, "in"),
  });
}

export async function askVerdicts(graph: PatchGraph, from: PortRef | null): Promise<void> {
  useWiringStore.getState().start(from);
  if (from === null) {
    return;
  }
  const verdicts = await wiringVerdicts(graph, from);
  useWiringStore.getState().settle(from, verdicts);
}

export function useConnections(workspace: Workspace) {
  const refusal = useCallback(
    (from: PortRef, to: PortRef): string | null =>
      refusalOf(workspace.context, workspace.graph, from, to),
    [workspace],
  );

  const onConnectStart: OnConnectStart = useCallback(
    (_event, { nodeId, handleId, handleType }) => {
      const from =
        handleType === "source" && nodeId !== null && handleId !== null
          ? { node: nodeId, port: handleId }
          : null;
      askVerdicts(workspace.graph, from).catch(toastError);
    },
    [workspace],
  );

  const isValidConnection: IsValidConnection = useCallback(
    (connection) =>
      refusal(
        { node: connection.source, port: connection.sourceHandle ?? "" },
        { node: connection.target, port: connection.targetHandle ?? "" },
      ) === null,
    [refusal],
  );

  const onConnect = useCallback(
    (connection: Connection) => {
      const edge: PatchEdge = {
        from: { node: connection.source, port: connection.sourceHandle ?? "" },
        to: { node: connection.target, port: connection.targetHandle ?? "" },
      };
      workspace.edit((snapshot) => ({ ...snapshot, graph: addEdge(snapshot.graph, edge) }));
      workspace.apply();
    },
    [workspace],
  );

  const reportRefusal = useCallback(
    (state: FinalConnectionState) => {
      if (state.isValid !== false || state.fromHandle == null || state.toHandle == null) {
        return;
      }
      const start = { node: state.fromHandle.nodeId, port: state.fromHandle.id ?? "" };
      const end = { node: state.toHandle.nodeId, port: state.toHandle.id ?? "" };
      const [from, to] = state.fromHandle.type === "target" ? [end, start] : [start, end];
      const reason = refusal(from, to);
      if (reason !== null) {
        pushToast(reason);
      }
    },
    [refusal],
  );

  const onConnectEnd = useCallback(
    (_event: MouseEvent | TouchEvent, state: FinalConnectionState) => {
      reportRefusal(state);
      useWiringStore.getState().clear();
    },
    [reportRefusal],
  );

  return { isValidConnection, onConnect, onConnectStart, onConnectEnd };
}
