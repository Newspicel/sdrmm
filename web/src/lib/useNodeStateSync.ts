import { type QueryClient, useQueryClient } from "@tanstack/react-query";
import { useEffect, useRef } from "react";
import { FUSION_KEY, SURVEY_KEY } from "./api";
import { useArrayStore } from "./arrays";
import { forgetNodes } from "./nodeState";
import { useRefusalStore } from "./refusals";
import { surfaceHub } from "./surface";
import type { ArrayStatus, PatchNode } from "./types";

const NODE_QUERIES = [FUSION_KEY, SURVEY_KEY] as const;

export function switchedWorkspace(last: number | null, next: number | null): boolean {
  return last !== null && next !== null && last !== next;
}

export function retryNodeState(queryClient: QueryClient): void {
  for (const queryKey of NODE_QUERIES) {
    void queryClient.refetchQueries({
      queryKey,
      predicate: (query) => query.state.status === "error",
    });
  }
  surfaceHub.retry();
}

export function goneNodes(drawn: ReadonlySet<string>, nodes: readonly PatchNode[]): string[] {
  const ids = new Set(nodes.map((node) => node.id));
  return [...drawn].filter((id) => !ids.has(id));
}

/** The nodes one loaded workspace drew. */
export interface Drawn {
  workspace: number | null;
  ids: ReadonlySet<string>;
}

export const NOTHING_DRAWN: Drawn = { workspace: null, ids: new Set() };

/**
 * The nodes that left a workspace's graph, and what it draws now. A graph still loading or a
 * switch to another workspace removes no node: its state belongs to the switch.
 */
export function leftNodes(
  drawn: Drawn,
  workspace: number | null,
  nodes: readonly PatchNode[],
): { gone: string[]; drawn: Drawn } {
  if (workspace === null) {
    return { gone: [], drawn };
  }
  const gone = drawn.workspace === workspace ? goneNodes(drawn.ids, nodes) : [];
  return { gone, drawn: { workspace, ids: new Set(nodes.map((node) => node.id)) } };
}

export function useNodeStateSync(
  workspace: number | null,
  nodes: readonly PatchNode[],
  arrays: readonly ArrayStatus[] | undefined,
): void {
  const queryClient = useQueryClient();
  const shown = useRef<number | null>(null);
  useEffect(() => {
    if (switchedWorkspace(shown.current, workspace)) {
      useRefusalStore.getState().reset();
      for (const queryKey of NODE_QUERIES) {
        void queryClient.invalidateQueries({ queryKey });
      }
    }
    if (workspace !== null) {
      shown.current = workspace;
    }
    useArrayStore.getState().seed(arrays ?? []);
  }, [workspace, arrays, queryClient]);

  const drawn = useRef<Drawn>(NOTHING_DRAWN);
  useEffect(() => {
    const left = leftNodes(drawn.current, workspace, nodes);
    forgetNodes(left.gone);
    drawn.current = left.drawn;
  }, [workspace, nodes]);
}
