import { keyedStatusStore } from "./liveStore";
import type { HuntStatus } from "./types";

export const FLUSH_MS = 40;

export const useHuntStore = keyedStatusStore<HuntStatus>({
  name: "hunt",
  flushMs: FLUSH_MS,
  pick: (event) => {
    if (event.type !== "HuntUpdate") {
      return null;
    }
    const { status } = event.data;
    const node = status.settings.node;
    return node == null ? null : { node, status };
  },
});
