import { forgetLiveNodes } from "./liveStore";
import { useRefusalStore } from "./refusals";

/** Drops what any store holds for nodes that left the graph. */
export function forgetNodes(ids: readonly string[]): void {
  if (ids.length === 0) {
    return;
  }
  forgetLiveNodes(ids);
  useRefusalStore.getState().forget(ids);
}
