import { useMutation, useQuery } from "@tanstack/react-query";
import { useCallback } from "react";
import { fusionQuery, resetFusion } from "./api";
import { omitNodes } from "./byNode";
import { defineLiveStore, type LiveState } from "./liveStore";
import { clearAction, flagAction } from "./refusals";
import type { ChannelStatus, DfFusionState, DfFusionView } from "./types";
import { useSeed } from "./useSeed";

interface Fusions {
  byNode: Readonly<Record<string, DfFusionState>>;
  statusByNode: Readonly<Record<string, ChannelStatus>>;
}

interface FusionActions {
  set: (node: string, state: DfFusionState, status?: ChannelStatus) => void;
}

export type FusionStore = LiveState<Fusions, FusionActions>;

function fused(
  node: string,
  fusion: DfFusionState,
  status: ChannelStatus | undefined,
): (state: Fusions) => Fusions {
  return (state) => ({
    byNode: { ...state.byNode, [node]: fusion },
    statusByNode:
      status === undefined ? state.statusByNode : { ...state.statusByNode, [node]: status },
  });
}

export const useFusionStore = defineLiveStore<Fusions, FusionActions>({
  name: "fusion",
  lifetime: "workspace",
  initial: () => ({ byNode: {}, statusByNode: {} }),
  observe: (event, set) => {
    if (event.type === "DfFusionUpdate") {
      const { node, state, status } = event.data;
      set(fused(node, state, status));
    }
  },
  forgetNodes: (state, nodes) => ({
    byNode: omitNodes(state.byNode, nodes),
    statusByNode: omitNodes(state.statusByNode, nodes),
  }),
  actions: (set) => ({ set: (node, state, status) => set(fused(node, state, status)) }),
});

export const FUSION_ACTION = "Fusion";
export const CLEAR_ACTION = "Clear";

export function useFusionSeed(node: string): void {
  const query = useQuery(fusionQuery(node));
  const held = useFusionStore((store) => store.byNode[node] !== undefined);
  const apply = useCallback(
    (view: DfFusionView) => useFusionStore.getState().set(node, view.state, view.status),
    [node],
  );
  useSeed(node, FUSION_ACTION, query, held, apply);
}

export function useFusionClear(node: string): { clear: () => void; pending: boolean } {
  const reset = useMutation({
    mutationFn: () => resetFusion(node),
    onSuccess: () => clearAction(node, CLEAR_ACTION),
    onError: (error) => flagAction(node, CLEAR_ACTION, error),
  });
  return { clear: () => reset.mutate(), pending: reset.isPending };
}
