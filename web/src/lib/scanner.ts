import { keyedStatusStore } from "./liveStore";
import type { ScannerStatus } from "./types";

export const FLUSH_MS = 150;

export const useScannerStore = keyedStatusStore<ScannerStatus>({
  name: "scanner",
  flushMs: FLUSH_MS,
  pick: (event) => {
    if (event.type !== "ScannerUpdate") {
      return null;
    }
    const { status } = event.data;
    const node = status.settings.node;
    return node == null ? null : { node, status };
  },
});
