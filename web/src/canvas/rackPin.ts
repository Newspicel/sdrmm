import { pushToast } from "../lib/toasts";
import type { RackLayout } from "../lib/types";
import { isPinned, pin, unpin } from "./graph";
import type { Edit } from "./workspaceEdits";

export const RACK_FULL = "Rack is full";

export function togglePin(rack: RackLayout, node: string, edit: (change: Edit) => void): void {
  const change = isPinned(rack, node) ? unpin : pin;
  if (change(rack, node) === rack) {
    pushToast(RACK_FULL, "info");
    return;
  }
  edit((snapshot) => ({ ...snapshot, rack: change(snapshot.rack ?? {}, node) }));
}
