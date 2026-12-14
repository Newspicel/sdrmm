import { useMutation } from "@tanstack/react-query";
import { nodeAction } from "./api";
import { statusStore } from "./liveStore";
import { clearAction, flagAction } from "./refusals";
import type { NodeAction, SkyMapStatus, SpectrometerStatus, StarTrackerStatus } from "./types";

export const useStarTrackerStore = statusStore<StarTrackerStatus>("starTracker", (event) =>
  event.type === "StarTrackerUpdate" ? event.data.status : null,
);

export const useSpectrometerStore = statusStore<SpectrometerStatus>("spectrometer", (event) =>
  event.type === "SpectrometerUpdate" ? event.data.status : null,
);

export const useSkyMapStore = statusStore<SkyMapStatus>("skyMap", (event) =>
  event.type === "SkyMapUpdate" ? event.data.status : null,
);

/** Sends a node's own actions and flags a refusal under `name` on its face. */
export function useSkyAction<A>(
  node: string,
  name: string,
  wrap: (action: A) => NodeAction,
): { act: (action: A) => void; pending: boolean } {
  const send = useMutation({
    mutationFn: (action: A) => nodeAction(node, wrap(action)),
    onSuccess: () => clearAction(node, name),
    onError: (error) => flagAction(node, name, error),
  });
  return { act: (action) => send.mutate(action), pending: send.isPending };
}
