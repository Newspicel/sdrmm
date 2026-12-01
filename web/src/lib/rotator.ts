import { statusStore } from "./liveStore";
import type { RotatorStatus } from "./types";

export const useRotatorStore = statusStore<RotatorStatus>("rotator", (event) =>
  event.type === "RotatorUpdate" ? event.data.status : null,
);
