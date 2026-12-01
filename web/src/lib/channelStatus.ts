import { keyedStatusStore } from "./liveStore";
import type { ChannelStatus, ParamChoice } from "./types";

export const useChannelStatusStore = keyedStatusStore<ChannelStatus>({
  name: "channelStatus",
  pick: (event) => (event.type === "ChannelStatus" ? event.data : null),
});

export function useChannelStatus(node: string): ChannelStatus | undefined {
  return useChannelStatusStore((store) => store.byNode[node]);
}

const NO_CHOICES: readonly ParamChoice[] = [];

export function statusChoices(status: ChannelStatus | undefined): readonly ParamChoice[] {
  return status?.choices ?? NO_CHOICES;
}
