import { useMutation } from "@tanstack/react-query";
import { controlSkyScan } from "./api";
import { statusStore } from "./liveStore";
import { clearAction, flagAction } from "./refusals";
import type { AimStatus, SkyScanStatus, SurveyAction } from "./types";

export const useAimStore = statusStore<AimStatus>("aim", (event) =>
  event.type === "AimUpdate" ? event.data.status : null,
);

export const useSkyScanStore = statusStore<SkyScanStatus>("skyScan", (event) =>
  event.type === "SkyScanUpdate" ? event.data.status : null,
);

export const SKY_SCAN_ACTION = "Sky scan";

export function useSkyScanControl(node: string): {
  control: (action: SurveyAction) => void;
  pending: boolean;
} {
  const send = useMutation({
    mutationFn: (action: SurveyAction) => controlSkyScan(node, action),
    onSuccess: (status) => {
      useSkyScanStore.getState().put(status);
      clearAction(node, SKY_SCAN_ACTION);
    },
    onError: (error) => flagAction(node, SKY_SCAN_ACTION, error),
  });
  return { control: (action) => send.mutate(action), pending: send.isPending };
}
