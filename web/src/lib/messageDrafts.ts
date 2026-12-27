import { omitNodes } from "./byNode";
import { type ByNode, defineLiveStore } from "./liveStore";
import type { Settings } from "./settingsForm";

/** The unsent message of each node, shared by every face that shows the node. */
export const useMessageDrafts = defineLiveStore<
  ByNode<Settings>,
  { draft: (node: string, message: Settings) => void }
>({
  name: "messageDrafts",
  lifetime: "client",
  initial: () => ({ byNode: {} }),
  forgetNodes: (state, nodes) => ({ byNode: omitNodes(state.byNode, nodes) }),
  actions: (set) => ({
    draft: (node, message) => set((state) => ({ byNode: { ...state.byNode, [node]: message } })),
  }),
});
